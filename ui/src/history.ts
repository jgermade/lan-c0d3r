// The rows of a tmux pane that the browser has while the person reads its
// history. They are asked for as they come into view (`scrollback.ts`); this
// keeps track of which are here and where they are now. No DOM here.
//
// Rows are numbered from the oldest that tmux had when reading began. When its
// history is full, tmux drops the oldest tenth, which moves every other row:
// each request brings some known rows along (`check`), and when they are not
// the expected ones, the rows have moved by a tenth more.

/** What the browser asks; `id` is added by the connection. */
export interface HistoryRequest {
  pane?: string
  col?: number
  row?: number
  from?: number
  count: number
  check?: number
  checks?: number
  peek?: boolean
}

export interface HistoryAnswer {
  pane: string
  left: number
  top: number
  width: number
  height: number
  alternate: boolean
  program_mouse: boolean
  tmux_mouse: boolean
  mode: boolean
  size: number
  limit: number
  from: number
  rows: string[]
  checked: string[]
}

const NUMBERS = ["left", "top", "width", "height", "size", "limit", "from"] as const
const FLAGS = ["alternate", "program_mouse", "tmux_mouse", "mode"] as const
const isRows = (value: unknown): value is string[] => Array.isArray(value) && value.every((row) => typeof row === "string")

export function parseHistory(value: Record<string, unknown>): HistoryAnswer | null {
  if (typeof value.pane !== "string" || !isRows(value.rows) || !isRows(value.checked)) return null
  if (!NUMBERS.every((key) => Number.isSafeInteger(value[key]) && (value[key] as number) >= 0)) return null
  if (!FLAGS.every((key) => typeof value[key] === "boolean")) return null
  if (!value.width || !value.height) return null
  return value as unknown as HistoryAnswer
}

/** Who scrolls: tmux's history, the program by the mouse, or by arrow keys. */
export type Scroller = "history" | "mouse" | "arrows"

export function scroller(answer: HistoryAnswer): Scroller {
  if (answer.mode) return answer.tmux_mouse ? "mouse" : "arrows"
  // With tmux's mouse off, it still passes the wheel on to a program that
  // asked for it. Arrow keys instead would go through old commands.
  if (answer.program_mouse && (answer.tmux_mouse || answer.alternate)) return "mouse"
  return answer.alternate ? "arrows" : "history"
}

/** Rows in one request: some screens, little to send. */
export const PIECE = 300
const ANCHOR = 20
/** Dropped tenths to look for before giving up: the whole history. */
const MAX_DROPS = 10

export interface Added {
  from: number
  rows: string[]
}

export class History {
  readonly pane: string
  /** Rows in all, with the ones not here yet. */
  total: number
  /** Where the screen began: rows above no longer change. */
  screen: number
  /** The older rows that are not here are gone from tmux too. */
  lost = false
  private rows: (string | undefined)[] = []
  private anchor: number
  private moved = 0
  private drops = 0

  constructor(first: HistoryAnswer) {
    this.pane = first.pane
    this.screen = first.size
    this.total = first.size + first.height
    this.anchor = Math.max(0, first.size - ANCHOR)
    this.store(first.from, first.rows)
  }

  /** The largest piece missing in `[top, bottom)`, the part nearest to `bottom`. */
  missing(top: number, bottom: number): Added | null {
    const first = this.lost ? this.total : Math.max(0, this.moved, top)
    let end = Math.min(this.total, bottom)
    while (end > first && this.rows[end - 1] !== undefined) end--
    if (end <= first) return null
    // A whole piece, past `top` if it takes: the reader is going there.
    const least = Math.max(this.moved, end - PIECE)
    let from = end
    while (from > least && this.rows[from - 1] === undefined) from--
    return { from, rows: new Array<string>(end - from).fill("") }
  }

  request(from: number, count: number): HistoryRequest {
    return {
      pane: this.pane,
      from: Math.max(0, from - this.moved),
      count,
      check: Math.max(0, this.anchor - this.moved),
      checks: Math.min(ANCHOR, this.screen - this.anchor),
    }
  }

  /** Whether the answer's rows are where they are thought to be; if not, ask again. */
  agrees(answer: HistoryAnswer): boolean {
    const checks = Math.min(ANCHOR, this.screen - this.anchor)
    if (!checks) return true
    const known = this.rows.slice(this.anchor, this.anchor + checks)
    if (answer.checked.length === checks && answer.checked.every((row, i) => row === known[i])) return true
    this.drops++
    this.moved += Math.max(1, Math.floor(answer.limit / 10))
    if (this.drops > MAX_DROPS || this.moved > this.anchor) this.lost = true
    return false
  }

  /** Keeps the rows that were missing, and gives them in order. */
  accept(answer: HistoryAnswer): Added[] {
    this.drops = 0
    const added: Added[] = []
    const start = answer.from + this.moved
    answer.rows.forEach((row, i) => {
      const at = start + i
      if (at >= this.total || this.rows[at] !== undefined) return
      const last = added.at(-1)
      if (last && last.from + last.rows.length === at) last.rows.push(row)
      else added.push({ from: at, rows: [row] })
      this.rows[at] = row
    })
    return added
  }

  /** How many rows came after the screen that is being read. */
  growth(answer: HistoryAnswer): number {
    return Math.max(0, answer.size + this.moved - this.screen)
  }

  /**
   * Goes on with what came since: the old screen's rows are forgotten, as
   * they were still changing. They are missing again from `screen` on.
   */
  extend(answer: HistoryAnswer): number {
    const from = this.screen
    // Rows that were passed by without loading cannot tell anything.
    const anchor = Math.max(0, from - ANCHOR)
    if (this.has(anchor, from)) this.anchor = anchor
    this.rows.length = from
    this.screen = answer.size + this.moved
    this.total = this.screen + answer.height
    return from
  }

  private has(from: number, to: number): boolean {
    for (let at = from; at < to; at++) if (this.rows[at] === undefined) return false
    return true
  }

  private store(from: number, rows: string[]): void {
    rows.forEach((row, i) => { this.rows[from + i] = row })
  }
}
