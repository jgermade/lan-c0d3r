// xterm.js is only here: as the judge of our own emulator. Both get the same
// bytes, and the screens have to be the same, cell by cell.

import { Terminal } from "@xterm/xterm"
import { describe, expect, it } from "vitest"
import { Emulator } from "./emulator"

const theme = { foreground: "#ffffff", background: "#000000" }
const run = (term: Terminal, data: string) => new Promise<void>((done) => term.write(data, done))

const color = (value: number, isDefault: boolean, isRgb: boolean) =>
  isDefault ? null : isRgb ? `rgb(${value >> 16},${(value >> 8) & 255},${value & 255})` : value

function theirs(term: Terminal) {
  const buffer = term.buffer.active
  const rows = []
  for (let y = 0; y < term.rows; y++) {
    const line = buffer.getLine(buffer.baseY + y)!
    rows.push(Array.from({ length: term.cols }, (_, x) => {
      const cell = line.getCell(x)!
      // It leaves halves of wide characters behind; ours are spaces.
      const half = cell.getWidth() === 0 && x > 0 && line.getCell(x - 1)!.getWidth() === 2
      const text = half ? (x === term.cols - 1 ? " " : "") : cell.getChars() || " "
      const bg = color(cell.getBgColor(), cell.isBgDefault(), cell.isBgRGB())
      if (text === " ") return [text, bg]
      return [text, bg, color(cell.getFgColor(), cell.isFgDefault(), cell.isFgRGB()), !!cell.isBold(), !!cell.isInverse(), !!cell.isUnderline()]
    }))
  }
  return { rows, x: Math.min(buffer.cursorX, term.cols - 1), y: buffer.cursorY, alternate: buffer.type === "alternate", above: buffer.type === "normal" ? buffer.baseY : 0 }
}

function ours(emulator: Emulator) {
  const rows = emulator.lines.map((line) => line.chars.map((text, x) => {
    const { bg, fg, bold, inverse, underline } = line.styles[x]
    // xterm.js may drop the half of a wide character in the last column.
    if (text === "" && x === emulator.cols - 1) return [" ", bg]
    return text === " " ? [text, bg] : [text, bg, fg, bold, inverse, underline]
  }))
  return { rows, x: emulator.column, y: emulator.cursor.y, alternate: emulator.alternate, above: emulator.alternate ? 0 : emulator.scrollback.length }
}

/** The same numbers every time, for a failure to be found again. */
function random(seed: number) {
  let state = seed
  return (below: number) => {
    state = (Math.imul(state, 1103515245) + 12345) & 0x7fffffff
    return (state >> 8) % below
  }
}

const WORDS = ["a", "word", "ls -la", "ñandú", "日本", "한", "│", "─────", "x".repeat(23), " ", "    ", "e\u0301"]

function piece(next: (below: number) => number): string {
  const n = () => (next(4) ? next(9) : next(40))
  const pick = <T>(from: readonly T[]) => from[next(from.length)]
  switch (next(12)) {
    case 0: return pick(["\r\n", "\r\n", "\n", "\r", "\b", "\t"])
    case 1: return `\x1b[${n()};${n()}H`
    case 2: return `\x1b[${n()}${pick(["A", "B", "C", "D", "E", "F", "G", "d", "e", "a", "`"])}`
    // xterm.js throws at `CSI 1 J` in the last cell: never from there.
    case 3: return next(6) === 0 ? "\r\x1b[1J" : `\x1b[${pick(["J", "2J", "K", "1K", "2K"])}`
    case 4: return `\x1b[${n()}${pick(["@", "P", "X", "L", "M", "S"])}`
    case 5: return `\x1b[${pick(["0", "1", "4", "7", "22", "24", "27", "31", "42", "39", "49", "97", "104", "38;5;200", "48;5;17", "38;2;1;2;3", "48;2;9;8;7", "1;31;44", ""])}m`
    case 6: return pick([`\x1b[${1 + next(4)};${6 + next(5)}r`, "\x1b[r", "\x1bM", "\x1bD", "\x1bE"])
    // Left out, because xterm.js does it its own way: the background of the
    // lines `CSI T` adds, a cursor saved (ESC 7) before the screen scrolls,
    // tab stops, which it has for each screen, and moving inside a region in origin mode. `emulator.test.ts` has them.
    case 8: return next(3) ? pick(WORDS) : `\x1b[m\x1b[${n()}T`
    case 7: return pick(["\x1b[?1049h", "\x1b[?1049l", "\x1b[?7l", "\x1b[?7h", "\x1b[4h", "\x1b[4l", "\x1b(0", "\x1b(B"])
    default: return pick(WORDS)
  }
}

type Screen = ReturnType<typeof ours>

function difference(sent: string[], mine: Screen, judge: Screen): string {
  const found = [`${sent.map((text) => JSON.stringify(text)).join(" ")}`]
  for (const key of ["x", "y", "alternate", "above"] as const) {
    if (mine[key] !== judge[key]) found.push(`${key}: ${mine[key]}, xterm.js ${judge[key]}`)
  }
  mine.rows.forEach((row, y) => {
    const x = row.findIndex((cell, at) => JSON.stringify(cell) !== JSON.stringify(judge.rows[y][at]))
    if (x < 0) return
    found.push(`row ${y} at ${x}: ${JSON.stringify(row[x])}, xterm.js ${JSON.stringify(judge.rows[y][x])}`)
    found.push(`  ${row.map((cell) => cell[0]).join("")}|`, `  ${judge.rows[y].map((cell) => cell[0]).join("")}|`)
  })
  return found.join("\n")
}

function same(mine: Screen, judge: Screen): boolean {
  return JSON.stringify(mine) === JSON.stringify(judge)
}

/** What differs after `sent`, or nothing; looks every few pieces. */
async function compare(cols: number, sent: string[], cut: (below: number) => number): Promise<{ at: number; text: string } | null> {
  const term = new Terminal({ cols, rows: 10, scrollback: 1000, allowProposedApi: true })
  const emulator = new Emulator({ cols, rows: 10, scrollback: 1000, theme, onReply: () => undefined })
  try {
    for (let i = 0; i < sent.length; i++) {
      await run(term, sent[i])
      // Cut anywhere: a sequence comes in as many pieces as the network likes.
      const at = cut(sent[i].length + 1)
      emulator.write(sent[i].slice(0, at))
      emulator.write(sent[i].slice(at))
      if (i % 5 !== 4 && i !== sent.length - 1) continue
      const [mine, judge] = [ours(emulator), theirs(term)]
      if (!same(mine, judge)) return { at: i + 1, text: difference(sent, mine, judge) }
    }
    return null
  } finally {
    term.dispose()
  }
}

/** Compares 60 random pieces; a difference comes with the fewest that show it. */
async function tryOut(seed: number): Promise<string | null> {
  const next = random(seed * 7919)
  const cols = 20 + next(20)
  let alternate = false
  let sent = Array.from({ length: 60 }, () => {
    const data = piece(next)
    if (!data.includes("?1049")) return data
    alternate = !alternate
    return alternate ? "\x1b[?1049h" : "\x1b[?1049l"
  })
  let found = await compare(cols, sent, next)
  if (!found) return null
  sent = sent.slice(0, found.at)
  for (let i = sent.length - 1; i >= 0; i--) {
    const less = sent.filter((_, at) => at !== i)
    const still = await compare(cols, less, () => 0)
    if (still) [sent, found] = [less, still]
  }
  return `seed ${seed}, ${cols} columns: ${found.text}`
}

describe("our emulator against xterm.js", () => {
  it("draws the same with thousands of random sequences", async () => {
    const found = await Promise.all(Array.from({ length: 1000 }, (_, seed) => tryOut(seed + 1)))
    const differences = found.filter((text) => text !== null)
    if (differences.length) expect.fail(`${differences.length} differ\n${differences.slice(0, 6).join("\n")}`)
  }, 60_000)
})
