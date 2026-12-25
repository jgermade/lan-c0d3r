// What a key sends to a terminal program, as xterm does it.

export interface Key {
  key: string
  code: string
  ctrlKey: boolean
  altKey: boolean
  shiftKey: boolean
  metaKey: boolean
  /** AltGr, which types characters. */
  altGraph: boolean
}

const CURSOR: Record<string, string> = { ArrowUp: "A", ArrowDown: "B", ArrowRight: "C", ArrowLeft: "D", Home: "H", End: "F" }
const EDITING: Record<string, number> = { Insert: 2, Delete: 3, PageUp: 5, PageDown: 6 }
const FUNCTION: Record<string, number> = { F5: 15, F6: 17, F7: 18, F8: 19, F9: 20, F10: 21, F11: 23, F12: 24 }
const DIGITS: Record<string, string> = { 2: "\0", 3: "\x1b", 4: "\x1c", 5: "\x1d", 6: "\x1e", 7: "\x1f", 8: "\x7f", "/": "\x1f" }

/** The control code of a character with Ctrl, if it has one. */
export function control(key: string, code = ""): string | null {
  if (key === " ") return "\0"
  if (key === "?") return "\x7f"
  if (/^[@-_a-z]$/.test(key)) return String.fromCharCode(key.charCodeAt(0) & 0x1f)
  if (key in DIGITS) return DIGITS[key]
  // A keyboard with other letters: by the key's place.
  if (key.length === 1 && key > "\x7f" && /^Key[A-Z]$/.test(code)) return String.fromCharCode(code.charCodeAt(3) & 0x1f)
  return null
}

/** The bytes for a key, or `null` when the browser has to deal with it: text, its own shortcuts. */
export function keyBytes(event: Key, application: boolean, mac: boolean): string | null {
  const { key, ctrlKey: ctrl, altKey: alt, shiftKey: shift } = event
  if (event.metaKey) return null
  const modifier = 1 + (shift ? 1 : 0) + (alt ? 2 : 0) + (ctrl ? 4 : 0)
  if (key in CURSOR) {
    // Word by word, as terminals do on a Mac.
    if (mac && modifier === 3 && key === "ArrowLeft") return "\x1bb"
    if (mac && modifier === 3 && key === "ArrowRight") return "\x1bf"
    if (modifier > 1) return `\x1b[1;${modifier}${CURSOR[key]}`
    return `\x1b${application ? "O" : "["}${CURSOR[key]}`
  }
  if (key in EDITING || key in FUNCTION) {
    // The browser pastes.
    if (key === "Insert" && shift) return null
    return `\x1b[${EDITING[key] ?? FUNCTION[key]}${modifier > 1 ? `;${modifier}` : ""}~`
  }
  if (/^F[1-4]$/.test(key)) {
    const final = "PQRS"[Number(key[1]) - 1]
    return modifier > 1 ? `\x1b[1;${modifier}${final}` : `\x1bO${final}`
  }
  const escape = alt ? "\x1b" : ""
  if (key === "Enter") return `${escape}\r`
  if (key === "Escape") return `${escape}\x1b`
  if (key === "Tab") return ctrl ? null : shift ? "\x1b[Z" : `${escape}\t`
  // Alone it is an edit of the text field, which phones need (`input.ts`).
  if (key === "Backspace") return ctrl ? `${escape}\b` : alt ? "\x1b\x7f" : null
  if (key.length !== 1 && !(ctrl && [...key].length === 1)) return null
  if (event.altGraph || (ctrl && alt && !mac && !/^[\x20-\x7e]$/.test(key))) return null
  if (ctrl) {
    // Ctrl+Shift+letter is the browser's: copy, paste, its tools.
    if (shift && /^[a-z]$/i.test(key)) return null
    const code = control(key, event.code)
    return code === null ? null : escape + code
  }
  return alt && !mac ? escape + key : null
}
