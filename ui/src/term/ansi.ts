// Text with its colours and attributes: SGR sequences, and the rows that tmux
// gives (`capture-pane -e`) as styled pieces.

import { clusters, type Cluster } from "./width"

export interface Style {
  fg: string | null
  bg: string | null
  bold: boolean
  dim: boolean
  italic: boolean
  underline: boolean
  strike: boolean
}

export interface Piece extends Style {
  text: string
  /** How much of the grid it takes. */
  cells: number
}

/** What a cell looks like, before a theme gives it its colours. */
export interface State {
  /** A palette number, a CSS colour, or the terminal's own. */
  fg: number | string | null
  bg: number | string | null
  bold: boolean
  dim: boolean
  italic: boolean
  underline: boolean
  strike: boolean
  inverse: boolean
  hidden: boolean
}

export interface Theme {
  foreground: string
  background: string
}

const ANSI = [
  "#2e3436", "#cc0000", "#4e9a06", "#c4a000", "#3465a4", "#75507b", "#06989a", "#d3d7cf",
  "#555753", "#ef2929", "#8ae234", "#fce94f", "#729fcf", "#ad7fa8", "#34e2e2", "#eeeeec",
]

export function paletteColor(index: number): string {
  if (index < 16) return ANSI[index]
  if (index >= 232) {
    const grey = 8 + (index - 232) * 10
    return `rgb(${grey},${grey},${grey})`
  }
  const cube = index - 16
  const level = (step: number) => (step ? 55 + step * 40 : 0)
  return `rgb(${level(Math.floor(cube / 36))},${level(Math.floor(cube / 6) % 6)},${level(cube % 6)})`
}

export const plain = (): State => ({
  fg: null, bg: null, bold: false, dim: false, italic: false, underline: false, strike: false, inverse: false, hidden: false,
})

const byte = (value: number | undefined) => value !== undefined && Number.isInteger(value) && value >= 0 && value <= 255

/** Reads `38`'s and `48`'s colour from `codes[at]`; says where it ends. */
function extended(codes: number[], at: number): [number | string | null, number] {
  if (codes[at] === 5) return [byte(codes[at + 1]) ? codes[at + 1] : null, at + 1]
  if (codes[at] === 2) {
    const rgb = codes.slice(at + 1, at + 4)
    return [rgb.length === 3 && rgb.every(byte) ? `rgb(${rgb.join(",")})` : null, at + 3]
  }
  return [null, at]
}

export function applySgr(state: State, parameters: string): void {
  const codes: number[] = []
  for (const parameter of parameters.split(";")) {
    const parts = parameter.split(":")
    if (parts.length === 1) codes.push(Number(parts[0] || 0))
    // `4:3`, a curly underline, is just underlined; `4:0` is not.
    else if (parts[0] === "4") state.underline = parts[1] !== "0"
    else if (parts[0] === "38" || parts[0] === "48") {
      // `38:2::R:G:B` has an empty colour space that `38;2;R;G;B` lacks.
      const values = parts.length === 6 ? [...parts.slice(0, 2), ...parts.slice(3)] : parts
      codes.push(...values.map(Number))
    }
  }
  if (parameters.includes(":") && !codes.length) return
  for (let i = 0; i < codes.length; i++) {
    const code = codes[i]
    if (code === 0) Object.assign(state, plain())
    else if (code === 1) state.bold = true
    else if (code === 2) state.dim = true
    else if (code === 3) state.italic = true
    else if (code === 4 || code === 21) state.underline = true
    else if (code === 7) state.inverse = true
    else if (code === 8) state.hidden = true
    else if (code === 9) state.strike = true
    else if (code === 22) state.bold = state.dim = false
    else if (code === 23) state.italic = false
    else if (code === 24) state.underline = false
    else if (code === 27) state.inverse = false
    else if (code === 28) state.hidden = false
    else if (code === 29) state.strike = false
    else if (code >= 30 && code <= 37) state.fg = code - 30
    else if (code === 38) [state.fg, i] = extended(codes, i + 1)
    else if (code === 39) state.fg = null
    else if (code >= 40 && code <= 47) state.bg = code - 40
    else if (code === 48) [state.bg, i] = extended(codes, i + 1)
    else if (code === 49) state.bg = null
    else if (code === 58) i = extended(codes, i + 1)[1]
    else if (code >= 90 && code <= 97) state.fg = code - 82
    else if (code >= 100 && code <= 107) state.bg = code - 92
  }
}

const css = (color: number | string | null) => (typeof color === "number" ? paletteColor(color) : color)

export function resolve(state: State, theme: Theme): Style {
  // Bold text of the first eight colours has the bright ones, as is usual.
  const bright = state.bold && typeof state.fg === "number" && state.fg < 8
  let fg = css(bright ? (state.fg as number) + 8 : state.fg)
  let bg = css(state.bg)
  if (state.inverse) [fg, bg] = [bg ?? theme.background, fg ?? theme.foreground]
  if (state.hidden) fg = "transparent"
  const { bold, dim, italic, underline, strike } = state
  return { fg, bg, bold, dim, italic, underline, strike }
}

export const DRAWING: Record<string, string> = {
  "`": "◆", a: "▒", b: "␉", c: "␌", d: "␍", e: "␊", h: "␤", i: "␋", f: "°", g: "±", j: "┘", k: "┐", l: "┌", m: "└", n: "┼", o: "⎺", p: "⎻", q: "─", r: "⎼", s: "⎽",
  t: "├", u: "┤", v: "┴", w: "┬", x: "│", y: "≤", z: "≥", "{": "π", "|": "≠", "}": "£", "~": "·",
}

// SGR, any other CSI, OSC (links), a character set, SO and SI, other controls.
const SEQUENCE =
  // eslint-disable-next-line no-control-regex
  /\x1b\[([\d;:]*)m|\x1b\[[0-?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[()][0-9A-Z]|\x0e|\x0f|[\x00-\x1f\x7f]/g

/** The rows' pieces. The style goes on from each row to the next, as in tmux. */
export function parseRows(rows: readonly string[], theme: Theme): Piece[][] {
  const state = plain()
  let drawing = false
  return rows.map((row) => {
    const pieces: Piece[] = []
    const push = (text: string) => {
      if (!text) return
      const shown = drawing ? text.replace(/[`-~]/g, (char) => DRAWING[char] ?? char) : text
      pieces.push({ text: shown, cells: clusters(shown).reduce((sum, { cells }) => sum + cells, 0), ...resolve(state, theme) })
    }
    let at = 0
    for (const match of row.matchAll(SEQUENCE)) {
      push(row.slice(at, match.index))
      at = match.index + match[0].length
      if (match[1] !== undefined) applySgr(state, match[1])
      else if (match[0] === "\x0e") drawing = true
      else if (match[0] === "\x0f") drawing = false
    }
    push(row.slice(at))
    trimEnd(pieces)
    return pieces
  })
}

/** Only recognise the submitted style of each CLI, never a bare input marker. */
export function submittedPrompt(pieces: readonly Piece[], program: string, archived: boolean): boolean {
  const first = pieces[0]
  if (!first) return false
  // Antigravity also uses a coloured > in the composer. Only consider
  // completed scrollback, never the editable part of a tmux snapshot.
  if (program === "agy" && archived && first.fg && first.text.startsWith(">"))
    return /^>\s+\S/u.test(pieces.map(piece => piece.text).join(""))
  if (program === "claude" && first.bg && first.text.startsWith("❯"))
    return /^❯\s+\S/u.test(pieces.map(piece => piece.text).join(""))
  if (program === "codex" && first.bold && first.dim && first.text.startsWith("›"))
    return /^›\s+\S/u.test(pieces.map(piece => piece.text).join(""))
  return false
}

/** Drops the spaces that end a row: only those with a colour are seen. */
export function trimEnd(pieces: Piece[]): void {
  for (let last = pieces.at(-1); last && !last.bg && !last.underline && !last.strike; last = pieces.at(-1)) {
    const length = last.text.length
    last.text = last.text.trimEnd()
    last.cells -= length - last.text.length
    if (last.text) break
    pieces.pop()
  }
}

/** The SGR sequence that gives `state`, from any other. */
export function sgr(state: State): string {
  const codes = ["0"]
  const flag = (on: boolean, code: string) => { if (on) codes.push(code) }
  flag(state.bold, "1")
  flag(state.dim, "2")
  flag(state.italic, "3")
  flag(state.underline, "4")
  flag(state.inverse, "7")
  flag(state.hidden, "8")
  flag(state.strike, "9")
  const color = (value: number | string | null, base: string) => {
    if (typeof value === "number") codes.push(base, "5", String(value))
    else if (value) codes.push(base, "2", ...value.slice(4, -1).split(","))
  }
  color(state.fg, "38")
  color(state.bg, "48")
  return `\x1b[${codes.join(";")}m`
}

// Latin, and the line and block drawing that a monospace font has.
const REGULAR = /^[\x20-\x7e\u00a0-\u00ac\u00ae-\u024f\u2500-\u259f][\u0300-\u036f]*$/
const ASCII = /^[\x20-\x7e]*$/

/**
 * Splits text where a character may come from another font, whose width is
 * not the grid's: those get a box of their `cells`; `0` is ordinary text.
 */
export function splitCells(text: string, fits = ({ text }: Cluster) => REGULAR.test(text)): Cluster[] {
  if (ASCII.test(text)) return text ? [{ text, cells: 0 }] : []
  const found: Cluster[] = []
  for (const cluster of clusters(text)) {
    if (!ASCII.test(cluster.text) && !fits(cluster)) found.push(cluster)
    else if (found.at(-1)?.cells === 0) found.at(-1)!.text += cluster.text
    else found.push({ text: cluster.text, cells: 0 })
  }
  return found
}
