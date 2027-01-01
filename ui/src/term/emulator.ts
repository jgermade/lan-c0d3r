// A terminal's screen: takes the bytes a program prints and keeps what they
// draw. No DOM here: `view.ts` shows it, `input.ts` types in it.
//
// It understands what programs send to an `xterm-256color`: tmux above all,
// and what shells and full-screen programs use without it.

import { applySgr, DRAWING, plain, resolve, sgr, trimEnd, type Piece, type State, type Theme } from "./ansi"
import { charWidth, clusters, joined } from "./width"

/** The second cell of a wide character. */
const TAIL = ""

export class Line {
  chars: string[]
  styles: State[]
  /** It goes on from the line above, which was full. */
  wrapped = false
  submitted = false
  /** Changes with every change, so that the view draws only what is new. */
  version = 0

  constructor(cols: number, style: State) {
    this.chars = new Array<string>(cols).fill(" ")
    this.styles = new Array<State>(cols).fill(style)
  }

  text(): string {
    return this.chars.join("").trimEnd()
  }
}

export interface Modes {
  applicationCursor: boolean
  bracketedPaste: boolean
  focusEvents: boolean
  /** What the mouse reports: nothing, presses, drags too, or every move. */
  mouse: "none" | "press" | "button" | "drag" | "any"
  sgrMouse: boolean
  cursorVisible: boolean
  cursorShape: "block" | "underline" | "bar"
  cursorBlink: boolean
}

export interface EmulatorOptions {
  cols: number
  rows: number
  /** Lines kept above the screen; when full, the oldest tenth goes. */
  scrollback: number
  theme: Theme
  /** Answers to a program's questions. */
  onReply(data: string): void
  /** A program copies (OSC 52). */
  onCopy?(text: string): void
}

interface Cursor {
  x: number
  y: number
  style: State
  charsets: [boolean, boolean]
  charset: 0 | 1
  origin: boolean
  /** The line is full: the next character goes to the next one. */
  full: boolean
}

const PLAIN: State = Object.freeze(plain())
const cellsOf = (char: string) => clusters(char)[0]?.cells ?? 1

/** Sequences longer than this are not kept. */
const MAX_SEQUENCE = 2 << 20

const defaults = (): Modes => ({
  applicationCursor: false, bracketedPaste: false, focusEvents: false, mouse: "none", sgrMouse: false,
  cursorVisible: true, cursorShape: "block", cursorBlink: true,
})
const cursor = (): Cursor => ({ x: 0, y: 0, style: PLAIN, charsets: [false, false], charset: 0, origin: false, full: false })

export class Emulator {
  cols: number
  rows: number
  modes = defaults()
  lines: Line[]
  scrollback: Line[] = []
  /** Lines that went up there in all, also those dropped since. */
  passed = 0
  readonly limit: number
  /** Holds the drawing while a program is in the middle of it (mode 2026). */
  synchronized = false
  cursor = cursor()

  private readonly options: EmulatorOptions
  private readonly decoder = new TextDecoder()
  private prompt: Line | null = null
  private rest = ""
  private saved = cursor()
  /** The main screen, while the other one is shown. */
  private main: { lines: Line[]; saved: Cursor; top: number; bottom: number } | null = null
  private top = 0
  private bottom: number
  private autowrap = true
  private insert = false
  private newline = false
  private tabs = new Set<number>()
  /** The last character printed, which the next one may join. */
  private last: { line: Line; x: number; cells: 1 | 2 } | null = null
  private versions = 0

  constructor(options: EmulatorOptions) {
    this.options = options
    this.cols = options.cols
    this.rows = options.rows
    this.limit = options.scrollback
    this.bottom = this.rows - 1
    this.lines = this.blankScreen()
    this.resetTabs()
  }

  get alternate(): boolean {
    return this.main !== null
  }

  /** The cursor's column: at the end of a full line it stays on the last. */
  get column(): number {
    return Math.min(this.cursor.x, this.cols - 1)
  }

  write(data: Uint8Array | string): void {
    this.parse(this.rest + (typeof data === "string" ? data : this.decoder.decode(data, { stream: true })))
  }

  // ---- The parser. An unfinished sequence waits in `rest` for what follows.

  private parse(text: string): void {
    this.rest = ""
    let at = 0
    while (at < text.length) {
      const code = text.charCodeAt(at)
      if (code >= 0x20 && code !== 0x7f && (code < 0x80 || code > 0x9f)) {
        at = this.print(text, at)
        continue
      }
      this.last = null
      if (code !== 0x1b) {
        this.control(code)
        at++
        continue
      }
      const end = this.escape(text, at + 1)
      if (end < 0) {
        if (text.length - at < MAX_SEQUENCE) this.rest = text.slice(at)
        return
      }
      at = end
    }
  }

  private print(text: string, at: number): number {
    const code = text.codePointAt(at)!
    // Half of a character that was cut in two.
    if (code >= 0xd800 && code <= 0xdbff && at + 1 === text.length) {
      this.rest = text.slice(at)
      return text.length
    }
    let char = String.fromCodePoint(code)
    const next = at + char.length
    if (code > 0x2ff && this.last) {
      const { line, x, cells } = this.last
      const together = joined(line.chars[x], cells, code)
      if (together) {
        line.chars[x] += char
        if (together > cells && x + 1 < this.cols) {
          this.put(line, x + 1, TAIL, line.styles[x])
          this.last.cells = 2
          if (this.cursor.x === x + 1) this.cursor.x++
          this.cursor.full = this.cursor.x >= this.cols
        }
        this.touch(line)
        return next
      }
    }
    if (this.cursor.charsets[this.cursor.charset]) char = DRAWING[char] ?? char
    const width = charWidth(code)
    // Something that joins, with nothing before it.
    if (width === 0) return next
    this.place(char, width)
    return next
  }

  private place(char: string, width: 1 | 2): void {
    const { cursor } = this
    if (cursor.full || (width === 2 && cursor.x === this.cols - 1 && this.cols > 1)) {
      if (this.autowrap) {
        if (!cursor.full) this.clear(this.lines[cursor.y], cursor.x, this.cols)
        this.index()
        cursor.x = 0
        this.lines[cursor.y].wrapped = true
      } else {
        cursor.x = this.cols - 1
        cursor.full = false
        // Half of it would not fit.
        if (width === 2) return
      }
      cursor.full = false
    }
    const line = this.lines[cursor.y]
    if (this.insert) this.insertCells(line, cursor.x, width, cursor.style)
    this.put(line, cursor.x, char, cursor.style)
    if (width === 2 && cursor.x + 1 < this.cols) this.put(line, cursor.x + 1, TAIL, cursor.style)
    this.touch(line)
    this.last = { line, x: cursor.x, cells: width }
    cursor.x += width
    cursor.full = cursor.x >= this.cols
  }

  /** Writes a cell; half of a wide character that it covers takes the other with it. */
  private put(line: Line, x: number, char: string, style: State): void {
    if (line.chars[x] === TAIL && char !== TAIL && x > 0) {
      line.chars[x - 1] = " "
      line.styles[x - 1] = style
    }
    if (x + 1 < line.chars.length && line.chars[x + 1] === TAIL && line.chars[x] !== TAIL) {
      line.chars[x + 1] = " "
      line.styles[x + 1] = style
    }
    line.chars[x] = char
    line.styles[x] = style
  }

  private control(code: number): void {
    const { cursor } = this
    if (code === 0x08) {
      cursor.x = Math.max(0, this.column - (cursor.full ? 0 : 1))
      if (cursor.full) cursor.x = Math.max(0, this.cols - 2)
      cursor.full = false
    } else if (code === 0x09) this.tab(1)
    else if (code >= 0x0a && code <= 0x0c) {
      if (this.newline) this.moveTo(0, cursor.y)
      this.index()
    } else if (code === 0x0d) {
      cursor.x = 0
      cursor.full = false
    } else if (code === 0x0e) cursor.charset = 1
    else if (code === 0x0f) cursor.charset = 0
  }

  /** Reads what follows an ESC; gives where it ends, or -1 when it is not all here. */
  private escape(text: string, at: number): number {
    if (at >= text.length) return -1
    const char = text[at]
    if (char === "[") return this.csi(text, at + 1)
    if (char === "]" || char === "P" || char === "X" || char === "^" || char === "_") return this.string(text, at + 1, char)
    if (char >= " " && char <= "/") {
      if (at + 1 >= text.length) return -1
      const final = text[at + 1]
      if (char === "(" || char === ")") this.cursor.charsets[char === "(" ? 0 : 1] = final === "0"
      else if (char === "#" && final === "8") {
        for (const line of this.lines) {
          line.chars.fill("E")
          line.styles.fill(PLAIN)
          this.touch(line)
        }
        this.moveTo(0, 0)
      }
      return at + 2
    }
    if (char === "\x1b") return at
    if (char === "7") this.save()
    else if (char === "8") this.restore()
    else if (char === "D") this.index()
    else if (char === "E") {
      this.moveTo(0, this.cursor.y)
      this.index()
    } else if (char === "M") this.reverseIndex()
    else if (char === "H") this.tabs.add(this.column)
    else if (char === "c") this.reset()
    return at + 1
  }

  private string(text: string, at: number, kind: string): number {
    for (let end = at; end < text.length; end++) {
      const code = text.charCodeAt(end)
      if (code === 0x18 || code === 0x1a) return end + 1
      if (code === 0x07 && kind === "]") {
        this.osc(text.slice(at, end))
        return end + 1
      }
      if (code !== 0x1b) continue
      if (end + 1 >= text.length) return -1
      const closed = text[end + 1] === "\\"
      if (closed && kind === "]") this.osc(text.slice(at, end))
      else if (closed && kind === "P") this.dcs(text.slice(at, end))
      return closed ? end + 2 : end
    }
    return -1
  }

  private osc(text: string): void {
    const separator = text.indexOf(";")
    const code = text.slice(0, separator < 0 ? undefined : separator)
    const value = separator < 0 ? "" : text.slice(separator + 1)
    // OSC 133 marks the prompt (A) before input. Only command execution
    // (C) makes it a history heading. A completed command (D) ends the pair.
    if (code === "133" && !this.alternate) {
      const mark = value.split(";", 1)[0]
      if (mark === "A") {
        this.prompt = this.lines[this.cursor.y]
        this.prompt.submitted = false
      } else if (mark === "C" || mark === "D") {
        if (mark === "C" && this.prompt?.text()) this.prompt.submitted = true
        this.prompt = null
      }
      return
    }
    if (code === "52") {
      const payload = value.slice(value.indexOf(";") + 1)
      // Reading the clipboard (`?`) is never answered.
      if (!value.includes(";") || !payload || payload === "?" || payload.length > 1024 * 1024) return
      try {
        this.options.onCopy?.(new TextDecoder().decode(Uint8Array.from(atob(payload), (char) => char.charCodeAt(0))))
      } catch {
        // Not base64.
      }
    } else if ((code === "10" || code === "11") && value === "?") {
      const { theme } = this.options
      const color = code === "10" ? theme.foreground : theme.background
      const parts = [1, 3, 5].map((from) => color.slice(from, from + 2).repeat(2))
      this.options.onReply(`\x1b]${code};rgb:${parts.join("/")}\x1b\\`)
    }
  }

  private dcs(text: string): void {
    // DECRQSS: only what programs ask to know the terminal by.
    if (!text.startsWith("$q")) return
    const asked = text.slice(2)
    const answers: Record<string, string> = {
      m: sgr(this.cursor.style).slice(2, -1),
      r: `${this.top + 1};${this.bottom + 1}`,
      " q": "2",
    }
    this.options.onReply(asked in answers ? `\x1bP1$r${answers[asked]}${asked}\x1b\\` : "\x1bP0$r\x1b\\")
  }

  private csi(text: string, at: number): number {
    let prefix = ""
    let parameters = ""
    let middle = ""
    for (let end = at; end < text.length; end++) {
      const code = text.charCodeAt(end)
      if (code === 0x1b) return end
      if (code === 0x18 || code === 0x1a) return end + 1
      if (code < 0x20) this.control(code)
      else if (code < 0x30) middle += text[end]
      else if (code < 0x3c) parameters += text[end]
      else if (code < 0x40) prefix += text[end]
      else if (code < 0x7f) {
        this.command(prefix, parameters, middle + text[end])
        return end + 1
      }
    }
    return -1
  }

  // ---- What the sequences do.

  private command(prefix: string, parameters: string, final: string): void {
    const { cursor } = this
    if (final === "m") {
      if (prefix) return
      if (parameters === "" || parameters === "0") {
        cursor.style = PLAIN
        return
      }
      const style = { ...cursor.style }
      applySgr(style, parameters)
      cursor.style = Object.freeze(style)
      return
    }
    const numbers = parameters.split(/[;:]/).map((part) => Math.min(Number(part) || 0, 1 << 20))
    const first = numbers[0]
    const count = Math.max(1, first)
    if (prefix === "?") {
      if (final === "h" || final === "l") for (const mode of numbers) this.setMode(mode, final === "h")
      else if (final === "n" && first === 6) this.reply(`?${cursor.y + 1};${this.column + 1}R`)
      else if (final === "$p") this.reply(`?${first};${this.modeState(first)}$y`)
      else if (final === "J") this.eraseDisplay(first)
      else if (final === "K") this.eraseLine(first)
      return
    }
    if (prefix === ">") {
      if (final === "c") this.reply(">0;276;0c")
      else if (final === "q") this.options.onReply("\x1bP>|lan-c0d3r\x1b\\")
      return
    }
    if (prefix) return
    switch (final) {
      case "@": this.edit((line) => this.insertCells(line, this.column, count, this.blank())); break
      case "A": this.moveUp(count); break
      case "B": this.moveDown(count); break
      case "e": this.moveTo(this.column, Math.min(cursor.origin ? this.bottom : this.rows, cursor.y + count)); break
      case "C": case "a": this.moveTo(this.column + count, cursor.y); break
      case "D": this.moveTo(this.column - count, cursor.y); break
      case "E": this.moveDown(count); this.moveTo(0, cursor.y); break
      case "F": this.moveUp(count); this.moveTo(0, cursor.y); break
      case "G": case "`": this.moveTo(count - 1, cursor.y); break
      case "H": case "f": this.position(numbers.length > 1 ? Math.max(1, numbers[1]) - 1 : 0, count - 1); break
      case "I": this.tab(count); break
      case "J": this.eraseDisplay(first); break
      case "K": this.eraseLine(first); break
      case "L": this.shiftLines(count); break
      case "M": this.shiftLines(-count); break
      case "P": this.edit((line) => this.deleteCells(line, this.column, count)); break
      case "S": this.scrollUp(count, false); break
      case "T": this.scrollDown(count); break
      case "X": this.edit((line) => this.clear(line, this.column, this.column + count)); break
      case "Z": this.tab(-count); break
      case "b": this.repeat(count); break
      case "c": if (first === 0) this.reply("?1;2c"); break
      case "d": this.position(this.column, count - 1); break
      case "g":
        if (first === 3) this.tabs.clear()
        else if (first === 0) this.tabs.delete(this.column)
        break
      case "h": case "l":
        for (const mode of numbers) {
          if (mode === 4) this.insert = final === "h"
          else if (mode === 20) this.newline = final === "h"
        }
        break
      case "n":
        if (first === 5) this.reply("0n")
        else if (first === 6) this.reply(`${cursor.y + 1 - (cursor.origin ? this.top : 0)};${this.column + 1}R`)
        break
      case "r": {
        const from = count - 1
        const to = Math.min(numbers[1] || this.rows, this.rows) - 1
        if (from >= to) break
        this.top = from
        this.bottom = to
        this.position(0, 0)
        break
      }
      case "s": this.save(); break
      case "u": this.restore(); break
      case "t": if (first === 18) this.reply(`8;${this.rows};${this.cols}t`); break
      case " q": {
        const shape = first || 1
        if (shape > 6) break
        this.modes.cursorShape = shape < 3 ? "block" : shape < 5 ? "underline" : "bar"
        this.modes.cursorBlink = shape % 2 === 1
        break
      }
      case "!p": this.softReset(); break
    }
  }

  private reply(text: string): void {
    this.options.onReply(`\x1b[${text}`)
  }

  private static readonly MOUSE: Record<number, Modes["mouse"]> = { 9: "press", 1000: "button", 1002: "drag", 1003: "any" }

  private setMode(mode: number, on: boolean): void {
    const { modes } = this
    if (mode in Emulator.MOUSE) modes.mouse = on ? Emulator.MOUSE[mode] : "none"
    else if (mode === 1) modes.applicationCursor = on
    else if (mode === 6) {
      this.cursor.origin = on
      this.position(0, 0)
    } else if (mode === 7) this.autowrap = on
    else if (mode === 12) modes.cursorBlink = on
    else if (mode === 25) modes.cursorVisible = on
    else if (mode === 47 || mode === 1047) this.setAlternate(on)
    else if (mode === 1048) on ? this.save() : this.restore()
    else if (mode === 1049) {
      if (on) this.save()
      this.setAlternate(on)
      if (!on) this.restore()
    } else if (mode === 1004) modes.focusEvents = on
    else if (mode === 1006) modes.sgrMouse = on
    else if (mode === 2004) modes.bracketedPaste = on
    else if (mode === 2026) this.synchronized = on
  }

  /** DECRPM: 1 set, 2 reset, 0 unknown. */
  private modeState(mode: number): 0 | 1 | 2 {
    const { modes } = this
    const states: Record<number, boolean> = {
      1: modes.applicationCursor, 6: this.cursor.origin, 7: this.autowrap, 12: modes.cursorBlink, 25: modes.cursorVisible,
      47: this.alternate, 1047: this.alternate, 1049: this.alternate, 1004: modes.focusEvents, 1006: modes.sgrMouse,
      2004: modes.bracketedPaste, 2026: this.synchronized,
    }
    if (mode in Emulator.MOUSE) return modes.mouse === Emulator.MOUSE[mode] ? 1 : 2
    return mode in states ? (states[mode] ? 1 : 2) : 0
  }

  private setAlternate(on: boolean): void {
    if (on === this.alternate) return
    this.prompt = null
    if (on) {
      this.main = { lines: this.lines, saved: this.saved, top: this.top, bottom: this.bottom }
      this.top = 0
      this.bottom = this.rows - 1
      this.saved = cursor()
      this.lines = this.blankScreen(this.blank())
    } else if (this.main) {
      // Each screen has its own region: one that a program left set in the
      // other does not reach the shell.
      ;({ lines: this.lines, saved: this.saved, top: this.top, bottom: this.bottom } = this.main)
      this.main = null
    }
  }

  private save(): void {
    this.saved = { ...this.cursor, charsets: [...this.cursor.charsets] }
  }

  private restore(): void {
    this.cursor = { ...this.saved, charsets: [...this.saved.charsets] }
    this.moveTo(this.cursor.x, this.cursor.y)
  }

  private softReset(): void {
    this.prompt = null
    this.modes.cursorVisible = true
    this.modes.applicationCursor = false
    this.insert = false
    this.autowrap = true
    this.top = 0
    this.bottom = this.rows - 1
    this.cursor.style = PLAIN
    this.cursor.origin = false
    this.cursor.charsets = [false, false]
    this.cursor.charset = 0
    this.saved = cursor()
  }

  private reset(): void {
    this.main = null
    this.softReset()
    this.modes = defaults()
    this.synchronized = false
    this.newline = false
    this.cursor = cursor()
    this.lines = this.blankScreen()
    this.scrollback = []
    this.resetTabs()
  }

  private resetTabs(from = 0): void {
    if (!from) this.tabs.clear()
    for (let x = Math.ceil(from / 8) * 8; x < this.cols; x += 8) this.tabs.add(x)
  }

  // ---- The cursor.

  private moveTo(x: number, y: number): void {
    this.cursor.x = Math.max(0, Math.min(this.cols - 1, x))
    this.cursor.y = Math.max(0, Math.min(this.rows - 1, y))
    this.cursor.full = false
  }

  /** `y` counts from the top of the region in origin mode. */
  private position(x: number, y: number): void {
    if (!this.cursor.origin) return this.moveTo(x, y)
    this.moveTo(x, Math.min(this.bottom, this.top + y))
  }

  private moveUp(count: number): void {
    const { y } = this.cursor
    this.moveTo(this.column, Math.max(y >= this.top ? this.top : 0, y - count))
  }

  private moveDown(count: number): void {
    const { y } = this.cursor
    this.moveTo(this.column, Math.min(y <= this.bottom ? this.bottom : this.rows - 1, y + count))
  }

  private tab(count: number): void {
    if (this.cursor.full && count > 0) return
    let x = this.column
    for (let left = Math.min(Math.abs(count), this.cols); left > 0; left--) {
      do x += Math.sign(count)
      while (x > 0 && x < this.cols - 1 && !this.tabs.has(x))
    }
    this.moveTo(x, this.cursor.y)
  }

  private index(): void {
    if (this.cursor.y === this.bottom) this.scrollUp(1)
    else if (this.cursor.y < this.rows - 1) this.cursor.y++
    // A line feed at the end of a full line stays on its last column.
    if (this.cursor.full) {
      this.cursor.x = this.cols - 1
      this.cursor.full = false
    }
  }

  private reverseIndex(): void {
    if (this.cursor.full) this.moveTo(this.cols - 1, this.cursor.y)
    if (this.cursor.y === this.top) this.scrollDown(1)
    else if (this.cursor.y > 0) this.cursor.y--
  }

  private repeat(count: number): void {
    const line = this.lines[this.cursor.y]
    const x = this.column - (this.cursor.full ? 0 : 1)
    const at = line.chars[x] === TAIL ? x - 1 : x
    if (at < 0) return
    const char = line.chars[at]
    for (let left = Math.min(count, this.cols * this.rows); left > 0; left--) this.place(char, line.chars[x] === TAIL ? 2 : 1)
    this.last = null
  }

  // ---- Lines and cells.

  private touch(line: Line): void {
    line.version = ++this.versions
  }

  /** What an erased cell looks like: only the background is left. */
  private blank(): State {
    const { bg } = this.cursor.style
    return bg === null ? PLAIN : Object.freeze({ ...plain(), bg })
  }

  private newLine(style: State = PLAIN): Line {
    const line = new Line(this.cols, style)
    this.touch(line)
    return line
  }

  private blankScreen(style: State = PLAIN): Line[] {
    return Array.from({ length: this.rows }, () => this.newLine(style))
  }

  private edit(change: (line: Line) => void): void {
    const line = this.lines[this.cursor.y]
    change(line)
    this.touch(line)
    if (this.cursor.full) this.moveTo(this.cols - 1, this.cursor.y)
  }

  private clear(line: Line, from: number, to: number): void {
    if (from === 0 && to >= this.cols) line.submitted = false
    const style = this.blank()
    for (let x = from; x < Math.min(to, this.cols); x++) this.put(line, x, " ", style)
    this.touch(line)
  }

  /** A wide character cut by a change leaves a space. */
  private mend(line: Line, style: State): void {
    line.chars.forEach((char, x) => {
      const cut = char === TAIL
        ? x === 0 || line.chars[x - 1] === TAIL || cellsOf(line.chars[x - 1]) < 2
        : cellsOf(char) === 2 && line.chars[x + 1] !== TAIL
      if (!cut) return
      line.chars[x] = " "
      line.styles[x] = style
    })
  }

  private insertCells(line: Line, x: number, count: number, style: State): void {
    const added = Math.min(count, this.cols - x)
    if (line.chars[x] === TAIL) this.put(line, x, " ", style)
    line.chars.splice(x, 0, ...new Array<string>(added).fill(" "))
    line.styles.splice(x, 0, ...new Array<State>(added).fill(style))
    line.chars.length = line.styles.length = this.cols
    this.mend(line, style)
  }

  private deleteCells(line: Line, x: number, count: number): void {
    const removed = Math.min(count, this.cols - x)
    line.chars.splice(x, removed)
    line.styles.splice(x, removed)
    line.chars.push(...new Array<string>(removed).fill(" "))
    line.styles.push(...new Array<State>(removed).fill(this.blank()))
    this.mend(line, this.blank())
  }

  private eraseLine(what: number): void {
    const line = this.lines[this.cursor.y]
    const from = what === 0 ? this.column : 0
    const to = what === 1 ? this.column + 1 : this.cols
    if (what > 2 || (what === 0 && this.cursor.full)) return
    this.clear(line, from, to)
    if (from === 0 && what !== 1) line.wrapped = false
  }

  private eraseDisplay(what: number): void {
    const { y } = this.cursor
    if (what === 3) this.scrollback = []
    if (what > 2) return
    if (what < 2) this.eraseLine(what)
    const from = what === 0 ? y + 1 : 0
    const to = what === 1 ? y : this.rows
    for (let row = from; row < to; row++) {
      this.clear(this.lines[row], 0, this.cols)
      this.lines[row].wrapped = false
    }
  }

  private shiftLines(count: number): void {
    this.moveTo(this.cursor.x, this.cursor.y)
    const { y } = this.cursor
    if (y < this.top || y > this.bottom) return
    const moved = Math.min(Math.abs(count), this.bottom - y + 1)
    for (let i = 0; i < moved; i++) {
      this.lines.splice(count > 0 ? this.bottom : y, 1)
      this.lines.splice(count > 0 ? y : this.bottom, 0, this.newLine(this.blank()))
    }
    this.moveTo(0, y)
  }

  private scrollUp(count: number, keep = true): void {
    for (let left = Math.min(count, this.bottom - this.top + 1); left > 0; left--) {
      const [gone] = this.lines.splice(this.top, 1)
      if (keep && this.top === 0 && !this.alternate && this.limit) {
        // As tmux does, so that whoever reads the history can follow it.
        if (this.scrollback.length >= this.limit) this.scrollback.splice(0, Math.max(1, Math.floor(this.limit / 10)))
        this.scrollback.push(gone)
        this.passed++
      }
      this.lines.splice(this.bottom, 0, this.newLine(this.blank()))
    }
  }

  private scrollDown(count: number): void {
    for (let left = Math.min(count, this.bottom - this.top + 1); left > 0; left--) {
      this.lines.splice(this.bottom, 1)
      this.lines.splice(this.top, 0, this.newLine(this.blank()))
    }
  }

  // ---- The size.

  resize(cols: number, rows: number): void {
    if (cols === this.cols && rows === this.rows) return
    const before = this.cols
    this.cols = cols
    this.last = null
    if (this.main) {
      this.lines = this.fit(this.lines, rows, this.cursor)
      const cursor = this.main.saved
      const kept = this.reflow(this.main.lines, before, rows, cursor)
      this.main.lines = kept
      this.main.top = 0
      this.main.bottom = rows - 1
    } else this.lines = this.reflow(this.lines, before, rows, this.cursor)
    this.rows = rows
    this.top = 0
    this.bottom = rows - 1
    this.resetTabs(before)
    this.cursor.y = Math.min(this.cursor.y, rows - 1)
    if (this.cursor.x > cols) this.cursor.x = cols
    this.cursor.full = this.cursor.x >= cols
  }

  /** Cuts or widens lines. A full-screen program draws them again. */
  private fit(lines: Line[], rows: number, at: Cursor): Line[] {
    const kept = lines.slice(Math.max(0, Math.min(at.y - rows + 1, lines.length - rows)))
    at.y -= lines.length - kept.length
    kept.length = Math.min(kept.length, rows)
    for (const line of kept) this.widen(line)
    while (kept.length < rows) kept.push(this.newLine())
    return kept
  }

  private widen(line: Line): void {
    while (line.chars.length < this.cols) {
      line.chars.push(" ")
      line.styles.push(PLAIN)
    }
    if (line.chars.length > this.cols) {
      line.chars.length = line.styles.length = this.cols
      this.mend(line, PLAIN)
    }
    this.touch(line)
  }

  /** Wraps the main screen's text and what is above it anew. */
  private reflow(lines: Line[], before: number, rows: number, at: Cursor): Line[] {
    const all = [...this.scrollback, ...lines]
    const was = this.scrollback.length + at.y
    let row = was
    let column = at.x
    let wrapped = all
    if (before !== this.cols) {
      wrapped = []
      for (let from = 0, to = 0; from < all.length; from = to) {
        to = from + 1
        while (to < all.length && all[to].wrapped) to++
        const chars = all.slice(from, to).flatMap((line) => line.chars)
        const styles = all.slice(from, to).flatMap((line) => line.styles)
        let length = chars.length
        while (length > 0 && chars[length - 1] === " " && styles[length - 1].bg === null) length--
        const cursorAt = was >= from && was < to ? (was - from) * before + at.x : -1
        for (let x = 0, take = 0; x === 0 || x < length; x += take) {
          take = Math.min(this.cols, length - x)
          if (chars[x + take] === TAIL && take > 1) take--
          const line = this.newLine()
          for (let i = 0; i < take; i++) {
            line.chars[i] = chars[x + i]
            line.styles[i] = styles[x + i]
          }
          line.wrapped = x > 0
          if (x === 0) {
            line.submitted = all[from].submitted
            if (this.prompt === all[from]) this.prompt = line
          }
          if (cursorAt >= x) {
            row = wrapped.length
            column = Math.min(this.cols, cursorAt - x)
          }
          wrapped.push(line)
          if (!take) break
        }
      }
    }
    // Empty lines under the cursor are only the rest of the screen.
    let end = wrapped.length
    while (end > row + 1 && end > rows && !wrapped[end - 1].text()) end--
    const first = Math.max(0, end - rows)
    const screen = wrapped.slice(first, end)
    while (screen.length < rows) screen.push(this.newLine())
    this.scrollback = this.limit ? wrapped.slice(0, first).slice(-this.limit) : []
    at.y = Math.max(0, row - first)
    at.x = column
    return screen
  }
}

/** A line's text by style, as the view draws it. */
export function linePieces(line: Line, theme: Theme, from = 0, to = line.chars.length): Piece[] {
  const pieces: Piece[] = []
  let style: State | null = null
  for (let x = from; x < to; x++) {
    let piece = pieces.at(-1)
    if (!piece || line.styles[x] !== style) {
      style = line.styles[x]
      piece = { text: "", cells: 0, ...resolve(style, theme) }
      pieces.push(piece)
    }
    // Half of a character that the edge cut.
    piece.text += x === from && line.chars[x] === TAIL ? " " : line.chars[x]
    piece.cells++
  }
  trimEnd(pieces)
  return pieces
}
