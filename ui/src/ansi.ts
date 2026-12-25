// Turns the rows tmux gives (`capture-pane -e`) into styled pieces of text:
// colours and attributes as SGR sequences, and line drawing after SO.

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
}

interface State {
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

// xterm.js's own sixteen colours, so the history looks like the live screen.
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

const plain = (): State => ({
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

function applySgr(state: State, parameters: string): void {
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

function resolve(state: State, theme: Theme): Style {
  // xterm.js draws bold text of the first eight colours in the bright ones.
  const bright = state.bold && typeof state.fg === "number" && state.fg < 8
  let fg = css(bright ? (state.fg as number) + 8 : state.fg)
  let bg = css(state.bg)
  if (state.inverse) [fg, bg] = [bg ?? theme.background, fg ?? theme.foreground]
  if (state.hidden) fg = "transparent"
  const { bold, dim, italic, underline, strike } = state
  return { fg, bg, bold, dim, italic, underline, strike }
}

const DRAWING: Record<string, string> = {
  "`": "◆", a: "▒", f: "°", g: "±", j: "┘", k: "┐", l: "┌", m: "└", n: "┼", o: "⎺", p: "⎻", q: "─", r: "⎼", s: "⎽",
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
      pieces.push({ text: shown, ...resolve(state, theme) })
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
    // tmux fills some rows with spaces: only those with a colour are seen.
    for (let last = pieces.at(-1); last && !last.bg && !last.underline && !last.strike; last = pieces.at(-1)) {
      last.text = last.text.trimEnd()
      if (last.text) break
      pieces.pop()
    }
    return pieces
  })
}

export type Cell = { text: string; cells: 0 | 1 | 2 }

const WIDE = /\p{Emoji_Presentation}|[\u1100-\u115f\u2e80-\u303e\u3041-\ua4cf\uac00-\ud7a3\uf900-\ufaff\ufe30-\ufe6f\uff00-\uff60\uffe0-\uffe6]|[\u{20000}-\u{3fffd}]/u
// Latin, and the line and block drawing that a monospace font has.
const REGULAR = /^[\x20-\x7e\u00a0-\u024f\u2500-\u259f]+/
const segmenter = "Segmenter" in Intl ? new Intl.Segmenter(undefined, { granularity: "grapheme" }) : null

/**
 * Splits text where a character may come from another font, whose width is
 * not the grid's: those get a box of their `cells`; `0` is ordinary text.
 */
export function splitCells(text: string): Cell[] {
  const found: Cell[] = []
  while (text) {
    const regular = REGULAR.exec(text)?.[0]
    if (regular) {
      found.push({ text: regular, cells: 0 })
      text = text.slice(regular.length)
      continue
    }
    const first = segmenter ? segmenter.segment(text)[Symbol.iterator]().next().value!.segment : String.fromCodePoint(text.codePointAt(0)!)
    found.push({ text: first, cells: WIDE.test(first) ? 2 : 1 })
    text = text.slice(first.length)
  }
  return found
}
