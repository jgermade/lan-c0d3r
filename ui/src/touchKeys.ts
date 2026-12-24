// The keys a phone's keyboard lacks, for the bar above it in a terminal.

export type TouchKey =
  | { id: string; label: string; name: string; bytes: string }
  /** A cursor key: its bytes depend on the terminal's mode and on Ctrl. */
  | { id: string; label: string; name: string; cursor: string }

const ctrl = (letter: string, name: string): TouchKey =>
  ({ id: `ctrl-${letter.toLowerCase()}`, label: `^${letter}`, name: `Control ${letter}: ${name}`, bytes: withCtrl(letter) })
const cursor = (id: string, label: string, name: string, final: string): TouchKey => ({ id, label, name, cursor: final })

/** Shown after Esc, Tab and the sticky Ctrl. */
export const TOUCH_KEYS: readonly TouchKey[] = [
  ctrl("C", "interrupt"),
  cursor("up", "↑", "Up", "A"),
  cursor("down", "↓", "Down", "B"),
  cursor("left", "←", "Left", "D"),
  cursor("right", "→", "Right", "C"),
  { id: "back-tab", label: "⇧Tab", name: "Shift Tab", bytes: "\x1b[Z" },
  ctrl("D", "end of input"),
  ctrl("R", "search history"),
  ctrl("Z", "suspend"),
  ctrl("L", "clear screen"),
  ctrl("B", "tmux prefix"),
  { id: "page-up", label: "PgUp", name: "Page up", bytes: "\x1b[5~" },
  { id: "page-down", label: "PgDn", name: "Page down", bytes: "\x1b[6~" },
  cursor("home", "Home", "Home", "H"),
  cursor("end", "End", "End", "F"),
]
export const ESC_KEY: TouchKey = { id: "esc", label: "Esc", name: "Escape", bytes: "\x1b" }
export const TAB_KEY: TouchKey = { id: "tab", label: "Tab", name: "Tab", bytes: "\t" }

export function touchKeyBytes(key: TouchKey, application: boolean, held: boolean): string {
  if ("bytes" in key) return key.bytes
  if (held) return `\x1b[1;5${key.cursor}`
  return `\x1b${application ? "O" : "["}${key.cursor}`
}

/** What Ctrl and a typed character send; anything without a control code stays as it is. */
export function withCtrl(text: string): string {
  if (text === " ") return "\0"
  if (text === "?") return "\x7f"
  return /^[@-_a-z]$/.test(text) ? String.fromCharCode(text.charCodeAt(0) & 0x1f) : text
}
