// Draws an `Emulator` on the page as ordinary text: the browser selects,
// zooms and reads it like any other. Only the rows that changed are drawn.

import { submittedPrompt, parseRows, splitCells, type Piece, type Theme } from "./ansi"
import { linePieces, type Emulator, type Line } from "./emulator"

export interface Cell {
  width: number
  height: number
}

/** A part of the screen, in cells. */
export interface Rect {
  left: number
  top: number
  width: number
  height: number
}

/** Text of the grid, at the font's own size. */
export class Painter {
  readonly theme: Theme
  cell: Cell = { width: 8, height: 17 }
  private readonly pen = document.createElement("canvas").getContext("2d")
  private readonly font: string
  private readonly size: number
  private readonly widths = new Map<string, number>()
  // Android has this one only as a coloured picture, far larger than its cell.
  private readonly android = /Android/.test(navigator.userAgent)

  constructor(theme: Theme, font: string, size: number) {
    this.theme = theme
    this.font = font
    this.size = size
  }

  /** Measures the font where it is used. */
  measure(root: HTMLElement): void {
    root.style.fontFamily = this.font
    root.style.fontSize = `${this.size}px`
    root.style.lineHeight = "normal"
    const probe = document.createElement("span")
    probe.style.position = "absolute"
    probe.textContent = "W".repeat(100)
    root.append(probe)
    const box = probe.getBoundingClientRect()
    probe.remove()
    if (box.width) this.cell = { width: box.width / 100, height: Math.ceil(box.height) }
    root.style.lineHeight = `${this.cell.height}px`
    this.widths.clear()
  }

  private widthOf(text: string): number {
    let width = this.widths.get(text)
    if (width === undefined) {
      if (this.pen) this.pen.font = `${this.size}px ${this.font}`
      width = this.pen?.measureText(text).width ?? 0
      if (this.widths.size > 5000) this.widths.clear()
      this.widths.set(text, width)
    }
    return width
  }

  row(pieces: readonly Piece[]): HTMLElement {
    const row = document.createElement("div")
    row.className = "term-row"
    row.style.height = `${this.cell.height}px`
    for (const piece of pieces) row.append(this.piece(piece))
    return row
  }

  private piece(piece: Piece): HTMLElement {
    const span = document.createElement("span")
    const { style } = span
    if (piece.fg) style.color = piece.fg
    if (piece.bg) style.backgroundColor = piece.bg
    if (piece.bold) style.fontWeight = "bold"
    if (piece.italic) style.fontStyle = "italic"
    if (piece.dim) style.opacity = "0.5"
    const lines = [piece.underline && "underline", piece.strike && "line-through"].filter(Boolean)
    if (lines.length) style.textDecoration = lines.join(" ")
    // A character that another font draws may be of any width: in a box of its
    // cells, and smaller when it would not fit.
    const fits = ({ text, cells }: { text: string; cells: number }) =>
      cells === 1 && Math.abs(this.widthOf(text) - this.cell.width) < 0.02
    for (const { text, cells } of splitCells(piece.text, fits)) {
      if (!cells) {
        span.append(text)
        continue
      }
      const shown = this.android && text === "\u23fa" ? "\u25cf" : text
      const box = document.createElement("span")
      const room = cells * this.cell.width
      const width = this.widthOf(shown)
      box.className = cells > 1 ? "cell wide" : "cell"
      box.style.width = `${room}px`
      box.style.height = `${this.cell.height}px`
      if (width > room + 0.5) box.style.fontSize = `${Math.max(0.4, room / width) * this.size}px`
      box.textContent = shown
      span.append(box)
    }
    return span
  }

  /** Rows as tmux gives them. */
  rows(rows: readonly string[], program: string, archivedRows: number): HTMLElement[] {
    return parseRows(rows, this.theme).map((pieces, index) => this.historyRow(pieces, program, index < archivedRows))
  }

  historyLine(line: Line, program: string): HTMLElement {
    return this.historyRow(linePieces(line, this.theme), program, true, line.submitted)
  }

  private historyRow(pieces: Piece[], program: string, archived: boolean, submitted = false): HTMLElement {
    const row = this.row(pieces)
    if ((program === "shell" && submitted) || submittedPrompt(pieces, program, archived)) {
      row.classList.add("scrollback-prompt")
      row.style.backgroundColor = pieces[0]?.bg ?? this.theme.background
    }
    return row
  }

  line(line: Line, from = 0, to = line.chars.length): HTMLElement {
    return this.row(linePieces(line, this.theme, from, Math.min(to, line.chars.length)))
  }
}

/** Some of the screen's rows, kept up to date in an element. */
export class Rows {
  readonly element: HTMLElement
  private readonly painter: Painter
  private drawn: { line: Line; version: number; key: string; row: HTMLElement }[] = []

  constructor(element: HTMLElement, painter: Painter) {
    this.element = element
    this.painter = painter
  }

  /** `skip`: a part of the screen that something else shows. */
  draw(lines: readonly Line[], from: number, to: number, skip: Rect | null = null): void {
    lines.forEach((line, y) => {
      const covered = skip !== null && y >= skip.top && y < skip.top + skip.height && from >= skip.left && to <= skip.left + skip.width
      const key = covered ? "covered" : `${from},${to}`
      const old = this.drawn[y]
      if (old && old.key === key && (covered || (old.line === line && old.version === line.version))) return
      const row = covered ? this.painter.row([]) : this.painter.line(line, from, to)
      if (old) old.row.replaceWith(row)
      else this.element.append(row)
      this.drawn[y] = { line, version: line.version, key, row }
    })
    for (const { row } of this.drawn.splice(lines.length)) row.remove()
  }

  /** Forgets what is drawn: the font changed. */
  clear(): void {
    this.drawn = []
    this.element.replaceChildren()
  }
}

export class CursorView {
  readonly element = document.createElement("div")
  constructor() {
    this.element.className = "term-cursor"
    this.element.setAttribute("aria-hidden", "true")
  }

  draw(emulator: Emulator, cell: Cell, focused: boolean, hidden: boolean): void {
    const { modes, column, cursor } = emulator
    const { element } = this
    element.hidden = hidden || !modes.cursorVisible
    if (element.hidden) return
    const char = emulator.lines[cursor.y]?.chars[column] ?? " "
    const wide = emulator.lines[cursor.y]?.chars[column + 1] === ""
    element.className = `term-cursor ${modes.cursorShape}${modes.cursorBlink ? " blink" : ""}${focused ? "" : " away"}`
    const left = `${column * cell.width}px`
    const top = `${cursor.y * cell.height}px`
    // It does not blink while it moves.
    if (element.style.left !== left || element.style.top !== top) {
      element.style.animation = "none"
      void element.offsetWidth
      element.style.animation = ""
    }
    Object.assign(element.style, { left, top, width: `${(wide ? 2 : 1) * cell.width}px`, height: `${cell.height}px` })
    element.textContent = char
  }
}
