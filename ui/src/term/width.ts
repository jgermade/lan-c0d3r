// How many cells of the grid text takes. This has to be what tmux counts, or
// the rest of the line lands in the wrong place: an emoji is two cells, with
// its skin tone, its variation selector or what a joiner adds to it included.

const ZERO = /^[\p{Mn}\p{Me}\p{Cf}\u1160-\u11ff]$/u
const WIDE_EMOJI = /^\p{Emoji_Presentation}$/u
const EMOJI = /^\p{Emoji}$/u

const WIDE: readonly [number, number][] = [
  [0x1100, 0x115f], [0x2e80, 0x303e], [0x3041, 0x33ff], [0x3400, 0x4dbf], [0x4e00, 0x9fff], [0xa000, 0xa4cf],
  [0xa960, 0xa97f], [0xac00, 0xd7a3], [0xf900, 0xfaff], [0xfe10, 0xfe19], [0xfe30, 0xfe6f], [0xff00, 0xff60],
  [0xffe0, 0xffe6], [0x17000, 0x18cff], [0x1b000, 0x1b2ff], [0x1f200, 0x1f2ff], [0x20000, 0x3fffd],
]
const known = new Map<number, 0 | 1 | 2>()

/** Cells of one character: 0 for what joins the one before. */
export function charWidth(code: number): 0 | 1 | 2 {
  if (code < 0x300) return code === 0xad || code >= 0x20 ? 1 : 0
  if (code >= 0x2500 && code < 0x25a0) return 1
  let width = known.get(code)
  if (width === undefined) {
    const char = String.fromCodePoint(code)
    const regional = code >= 0x1f1e6 && code <= 0x1f1ff
    width = ZERO.test(char) ? 0
      : WIDE.some(([from, to]) => code >= from && code <= to) || (WIDE_EMOJI.test(char) && !regional) ? 2 : 1
    known.set(code, width)
  }
  return width
}

/**
 * Whether `code` is part of the character before it, and how many cells they
 * take together. `null`: it stands on its own.
 */
export function joined(before: string, cells: 1 | 2, code: number): 1 | 2 | null {
  // An emoji in its text form, asked to be a picture.
  if (code === 0xfe0f) return EMOJI.test(before) && before.codePointAt(0)! > 0xff ? 2 : cells
  if (charWidth(code) === 0) return cells
  if (before.endsWith("\u200d")) return 2
  if (code >= 0x1f3fb && code <= 0x1f3ff && EMOJI.test(String.fromCodePoint(before.codePointAt(0)!)) && before.codePointAt(0)! > 0xff) return 2
  const flag = (value: number) => value >= 0x1f1e6 && value <= 0x1f1ff
  return flag(code) && before.length === 2 && flag(before.codePointAt(0)!) ? 2 : null
}

export interface Cluster {
  text: string
  cells: number
}

/** The characters of `text` as they fill the grid. */
export function clusters(text: string): Cluster[] {
  const found: Cluster[] = []
  for (const char of text) {
    const code = char.codePointAt(0)!
    const last = found.at(-1)
    const cells = last ? joined(last.text, last.cells as 1 | 2, code) : null
    if (last && cells) {
      last.text += char
      last.cells = cells
    } else found.push({ text: char, cells: charWidth(code) || 1 })
  }
  return found
}
