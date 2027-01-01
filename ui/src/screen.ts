// A terminal on the page, wired to a `TerminalConnection`: our own emulator,
// drawing, typing and scrolling (`term/`). It is loaded when the first
// terminal opens, so the machines page does not carry it. (Imports written in
// a component's script are bundled with it: this one has to live in a module.)

import type { MachineStatus } from "./api"
import { assertPasskey } from "./passkeys"
import { copyText } from "./clipboard"
import { Emulator } from "./term/emulator"
import { textInput } from "./term/input"
import { keyBytes } from "./term/keys"
import { mouseReport, type MouseAction } from "./term/mouse"
import { Reader } from "./term/reader"
import { CursorView, Painter, Rows } from "./term/view"
import { HistoryInterrupted, TerminalConnection, type TerminalState } from "./terminal"
import { showToast } from "./toast"
import { touchKeyBytes, withCtrl, type TouchKey } from "./touchKeys"

const FONT = 'ui-monospace, SFMono-Regular, Menlo, Consolas, "Liberation Mono", monospace'
const FONT_SIZE = 14
const THEME = { background: "#0d121c", foreground: "#f1f5f9" }
/** A program that says it is drawing and never ends is shown anyway. */
const DRAWING_LIMIT = 200
/** Room for the scroll bar, where it takes some. */
const SCROLL_BAR = 14

export function terminalColumns(fitted: number, mobile: boolean): number {
  return mobile ? Math.max(80, fitted) : fitted
}

/** A tap must start and end on the visible input row, without a drag. */
export function tapWrites(start: number, end: number, cursor: number): boolean {
  return start === cursor && end === cursor
}

/** Text to paste: Enter for each line end, and marked where a program asks. */
export function pasteBytes(text: string, bracketed: boolean): string {
  const lines = text.replace(/\r?\n/g, "\r")
  // It could not end the paste by itself and go on as if typed.
  return bracketed ? `\x1b[200~${lines.replaceAll("\x1b", "")}\x1b[201~` : lines
}

export interface Screen {
  machineStatus(status: MachineStatus): void
  retry(): void
  /** For typing. On a phone it does nothing: it would open the keyboard. */
  focus(): void
  /** Opens a phone's keyboard; only from a tap. */
  openKeyboard(): void
  /** Paste literal text, without a newline or automatically submitting it. */
  paste(text: string): void
  /** Sends a key of the bar above a phone's keyboard. */
  press(key: TouchKey): void
  /** Holds Ctrl for the next key; `onCtrl` says when it is let go. */
  holdCtrl(on: boolean): void
  /** Leaves the history for the live screen. */
  toLatest(): void
  /** Closes the connection and removes the terminal. */
  dispose(): void
}

/** Whether fingers are the way to point here. */
export const touches = () => window.matchMedia("(hover: none) and (pointer: coarse)").matches

export async function openScreen(
  host: HTMLElement,
  url: (cols: number, rows: number) => string,
  onState: (state: TerminalState) => void,
  reconnect = true,
  onCtrl: (held: boolean) => void = () => undefined,
  /** Reading the history began or ended. */
  onReading: (reading: boolean) => void = () => undefined,
  /** A tmux session, which keeps the history itself. */
  tmux = false,
  /** Whether an agent runs in it now, and not a shell. */
  agent: () => boolean = () => false,
  program: () => string = () => "shell",
): Promise<Screen> {
  await import("./term/term.css")
  const mac = /Mac|iPhone|iPad/.test(navigator.platform)
  const listeners = new AbortController()
  const { signal } = listeners

  const root = document.createElement("div")
  root.className = "term"
  // A click leaves the focus here, so that a selection stays.
  root.tabIndex = -1
  const field = document.createElement("textarea")
  field.className = "term-input"
  const composing = document.createElement("div")
  composing.className = "term-composing"
  const grid = document.createElement("div")
  grid.className = "term-rows"
  const cursor = new CursorView()
  root.append(grid, field, composing, cursor.element)
  host.append(root)

  const painter = new Painter(THEME, FONT, FONT_SIZE)
  painter.measure(root)
  const mobile = window.matchMedia("(max-width: 52rem)")
  const fitting = () => {
    const style = getComputedStyle(host)
    const width = host.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight)
    const height = host.clientHeight - parseFloat(style.paddingTop) - parseFloat(style.paddingBottom)
    const { cell } = painter
    return {
      cols: Math.max(2, terminalColumns(Math.floor((width - (touches() ? 0 : SCROLL_BAR)) / cell.width), mobile.matches)),
      rows: Math.max(1, Math.floor(height / cell.height)),
    }
  }
  const shown = () => host.clientWidth > 0 && host.clientHeight > 0
  const size = shown() ? fitting() : { cols: 80, rows: 24 }

  const emulator = new Emulator({
    ...size,
    // tmux draws its screen again instead of printing lines: what would go
    // here is not the history.
    scrollback: tmux ? 0 : 5000,
    theme: THEME,
    onReply: (data) => connection.send(data),
    onCopy: (text) => {
      void copyText(text).then((copied) => { if (copied) showToast("Copied to clipboard.") })
    },
  })
  const connection = new TerminalConnection({
    url, reconnect, verify: reconnect ? undefined : assertPasskey,
    onOutput: (data) => {
      emulator.write(data)
      reader.touched()
      draw()
    },
    onState: (state) => {
      if (state.kind === "open") {
        // Attached again: tmux starts from nothing.
        emulator.write(tmux && opened ? "\x1bc" : "\x1b[?2026l")
        opened = true
        reader.touched()
        reader.look()
        focus()
      }
      onState(state)
    },
  })
  let opened = false
  const reader = new Reader({
    root, emulator, painter, agent, program,
    ask: tmux ? (request) => connection.history(request) : undefined,
    send: (data) => connection.send(data),
    onReading: (reading) => {
      draw()
      onReading(reading)
    },
    onError: (error) => {
      if (!(error instanceof HistoryInterrupted)) showToast(`Could not read the history: ${error.message}.`, { tone: "error" })
    },
  })

  // ---- Drawing, once for each frame at most.

  const rows = new Rows(grid, painter)
  let frame = 0
  let heldSince = 0
  let typedAt = -Infinity
  const paint = () => {
    frame = 0
    if (emulator.synchronized) {
      heldSince ||= performance.now()
      if (performance.now() - heldSince < DRAWING_LIMIT) {
        draw()
        return
      }
    }
    heldSince = 0
    const { cell } = painter
    root.style.width = `${emulator.cols * cell.width}px`
    root.style.height = `${emulator.rows * cell.height}px`
    reader.draw()
    rows.draw(emulator.lines, 0, emulator.cols, reader.rect)
    cursor.draw(emulator, cell, document.activeElement === field, reader.active)
    const left = emulator.column * cell.width
    const top = emulator.cursor.y * cell.height
    composing.style.left = `${left}px`
    composing.style.top = `${top}px`
    // The field goes with the cursor, for the keyboard's own windows; not out
    // of sight, where the browser would scroll to it.
    const most = host.scrollLeft + host.clientWidth - 24
    field.style.left = `${Math.max(host.scrollLeft, Math.min(left, most))}px`
    field.style.top = `${top}px`
    if (performance.now() - typedAt < 1000) follow(left)
  }
  const draw = () => { frame ||= requestAnimationFrame(paint) }
  /** On a phone not all columns are seen: the one being written is. */
  const follow = (left: number) => {
    const { cell } = painter
    if (host.scrollWidth <= host.clientWidth + 1) return
    const margin = 4 * cell.width
    if (left + margin > host.scrollLeft + host.clientWidth) host.scrollLeft = left + margin - host.clientWidth
    else if (left < host.scrollLeft + cell.width) host.scrollLeft = Math.max(0, left - host.clientWidth / 2)
  }

  // ---- Typing.

  let ctrlHeld = false
  const holdCtrl = (on: boolean) => {
    if (on === ctrlHeld) return
    ctrlHeld = on
    onCtrl(on)
  }
  const typed = (data: string) => {
    reader.close()
    typedAt = performance.now()
    connection.send(data)
  }
  const paste = (text: string) => {
    typed(pasteBytes(text, emulator.modes.bracketedPaste))
    input.settle()
  }
  // Those languages choose among characters for what is typed; the others see
  // each letter as it is, and corrections as they come.
  const input = textInput(field, !touches() || /^(zh|ja|ko)/.test(navigator.language), {
    type: ({ erased, text }) => {
      if (ctrlHeld && !erased && text) {
        holdCtrl(false)
        typed(withCtrl(text[0]) + text.slice(1))
        input.settle()
      } else typed("\x7f".repeat(erased) + text)
    },
    paste,
    composing: (text) => { composing.textContent = text },
  })
  const focus = () => { if (!touches() && shown()) field.focus({ preventScroll: true }) }
  const openKeyboard = () => {
    // With the focus already here, a keyboard that was put away stays so.
    if (document.activeElement === field) field.blur()
    field.focus({ preventScroll: true })
    typedAt = performance.now()
    draw()
  }

  const selected = () => {
    const selection = document.getSelection()
    return selection && !selection.isCollapsed && root.contains(selection.anchorNode) ? selection : null
  }
  root.addEventListener("keydown", (event) => {
    if (event.isComposing || event.keyCode === 229) return
    if (event.shiftKey && !event.ctrlKey && !event.altKey && (event.key === "PageUp" || event.key === "PageDown")) {
      reader.page(event.key === "PageUp" ? -0.9 : 0.9)
      event.preventDefault()
      return
    }
    // Ctrl+C copies what is selected, once; then it interrupts again.
    const selection = event.ctrlKey && !event.altKey && event.key.toLowerCase() === "c" ? selected() : null
    if (selection) {
      event.preventDefault()
      void copyText(selection.toString()).then((copied) => { if (copied) showToast("Copied to clipboard.") })
      selection.removeAllRanges()
      return
    }
    if (reader.active && event.key === "Escape") {
      event.preventDefault()
      reader.close()
      focus()
      return
    }
    const key = {
      key: event.key, code: event.code, ctrlKey: event.ctrlKey, altKey: event.altKey, shiftKey: event.shiftKey,
      metaKey: event.metaKey, altGraph: event.getModifierState("AltGraph"),
    }
    let bytes = keyBytes(key, emulator.modes.applicationCursor, mac)
    if (event.target !== field && bytes === null) {
      if (event.key === "Backspace" && !event.metaKey) bytes = "\x7f"
      // The text of this very key goes to the field.
      else if ([...event.key].length === 1 && !event.ctrlKey && !event.metaKey) field.focus({ preventScroll: true })
    }
    if (bytes === null) return
    event.preventDefault()
    event.stopPropagation()
    if (event.target !== field) field.focus({ preventScroll: true })
    if (ctrlHeld) holdCtrl(false)
    typed(bytes)
    input.settle()
  }, { signal })
  root.addEventListener("paste", (event) => {
    if (event.target === field) return
    event.preventDefault()
    const text = event.clipboardData?.getData("text/plain")
    if (text) paste(text)
    focus()
  }, { signal })
  for (const [name, report] of [["focus", "\x1b[I"], ["blur", "\x1b[O"]] as const) {
    field.addEventListener(name, () => {
      if (emulator.modes.focusEvents) connection.send(report)
      draw()
    }, { signal })
  }

  // ---- The mouse: the program's if it asks, the browser's otherwise or with
  // Shift. While reading, always the browser's, to select.

  let pressed: number | null = null
  let reported = ""
  const report = (action: MouseAction, button: number, event: MouseEvent) => {
    const { col, row } = reader.cellAt(event.clientX, event.clientY)
    const data = mouseReport(emulator.modes, { action, button, col, row, shift: event.shiftKey, alt: event.altKey, ctrl: event.ctrlKey })
    const place = `${action}${button},${col},${row}`
    if (!data || (action === "move" && place === reported)) return
    reported = place
    connection.send(data)
  }
  let pointer = "mouse"
  let tappedAt = -Infinity
  let tap: { x: number; y: number; row: number } | null = null
  // Unlike mouse reports, a tap in the padding must not snap to the nearest row.
  const rowAt = (event: MouseEvent) =>
    Math.floor((event.clientY - root.getBoundingClientRect().top) / painter.cell.height)
  host.addEventListener("pointerdown", (event) => {
    pointer = event.pointerType
    tap = null
    if (pointer !== "touch" && !touches()) return
    // A finger takes over from horizontal cursor following immediately.
    typedAt = -Infinity
    if (event.isPrimary && !reader.active && root.contains(event.target as Node)) {
      tap = { x: event.clientX, y: event.clientY, row: rowAt(event) }
    }
  }, { signal })
  host.addEventListener("pointermove", (event) => {
    if (tap && Math.hypot(event.clientX - tap.x, event.clientY - tap.y) >= 6) tap = null
  }, { signal })
  host.addEventListener("pointercancel", () => { tap = null }, { signal })
  root.addEventListener("mousedown", (event) => {
    if (pointer === "touch") {
      // A tap does not take the focus from the field: the keyboard would
      // close. (Selecting, with a long press, does not come this way.)
      event.preventDefault()
      return
    }
    if (reader.active || event.shiftKey || emulator.modes.mouse === "none") return
    event.preventDefault()
    document.getSelection()?.removeAllRanges()
    focus()
    pressed = event.button
    report("press", event.button, event)
  }, { signal })
  window.addEventListener("mousemove", (event) => {
    if (pressed !== null) report("move", pressed, event)
    else if (pointer !== "touch" && emulator.modes.mouse === "any" && !reader.active && root.contains(event.target as Node)) report("move", 3, event)
  }, { signal })
  window.addEventListener("mouseup", (event) => {
    if (pressed === null) return
    report("release", pressed, event)
    pressed = null
  }, { signal })
  root.addEventListener("contextmenu", (event) => {
    if (pointer !== "touch" && !event.shiftKey && !reader.active && emulator.modes.mouse !== "none") event.preventDefault()
  }, { signal })
  host.addEventListener("click", (event) => {
    if (selected()) return
    if (pointer !== "touch" && !touches()) {
      if (!reader.active) focus()
      return
    }
    // A tap. It opens the keyboard only where one writes, not to read.
    const start = tap
    tap = null
    if (!start || reader.active) return
    const again = event.timeStamp - tappedAt < 600
    tappedAt = event.timeStamp
    // For a program with the mouse, or to go to another of tmux's panes or
    // windows. Not otherwise, nor twice: two taps are a double click, with
    // which tmux goes into its copy mode, where letters are commands.
    if (root.contains(event.target as Node) && (reader.programHasMouse || (!again && !reader.covers(event.clientX, event.clientY)))) {
      report("press", 0, event)
      report("release", 0, event)
    }
    if (emulator.modes.cursorVisible && tapWrites(start.row, rowAt(event), emulator.cursor.y)) openKeyboard()
  }, { signal })

  // ---- The size: fits the box when it changes, once it settles, and when its
  // tab comes back to the front. A hidden one has no size to fit to.

  const fit = () => {
    if (!shown()) return
    const { width, height } = painter.cell
    painter.measure(root)
    if (painter.cell.width !== width || painter.cell.height !== height) {
      reader.close()
      rows.clear()
      reader.repaint()
    }
    const { cols, rows: lines } = fitting()
    const before = { cols: emulator.cols, rows: emulator.rows }
    if (cols !== before.cols || lines !== before.rows) {
      emulator.resize(cols, lines)
      connection.resize(cols, lines)
      reader.resized(cols - before.cols, lines - before.rows)
    }
    draw()
  }
  let settle: ReturnType<typeof setTimeout> | undefined
  const observer = new ResizeObserver(() => {
    clearTimeout(settle)
    settle = setTimeout(fit, 80)
  })
  observer.observe(host)
  mobile.addEventListener("change", fit, { signal })

  draw()
  connection.connect(emulator.cols, emulator.rows)
  return {
    machineStatus: (status) => connection.machineStatus(status),
    retry: () => connection.retry(),
    focus,
    openKeyboard,
    press: (key) => {
      typed(touchKeyBytes(key, emulator.modes.applicationCursor, ctrlHeld))
      holdCtrl(false)
      input.settle()
    },
    holdCtrl,
    paste: (text) => {
      paste(text)
      focus()
    },
    toLatest: () => {
      reader.close()
      focus()
    },
    dispose: () => {
      listeners.abort()
      clearTimeout(settle)
      cancelAnimationFrame(frame)
      observer.disconnect()
      input.dispose()
      reader.dispose()
      connection.close()
      root.remove()
    },
  }
}
