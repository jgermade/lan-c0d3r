import { describe, expect, it } from "vitest"
import { History, parseHistory, PIECE, scroller, type HistoryAnswer, type HistoryRequest } from "./history"

/** A pane as tmux keeps it: a full history drops its oldest tenth. */
class Pane {
  private lines: string[] = []
  constructor(private limit = 1000, private height = 10) {}
  print(from: number, to: number) {
    for (let n = from; n <= to; n++) {
      if (this.lines.length - this.height >= this.limit) this.lines.splice(0, this.limit / 10)
      this.lines.push(`line ${n}`)
    }
    return this
  }
  clear() { this.lines = this.lines.slice(-this.height) }
  ask({ from, count, check = 0, checks = 0 }: HistoryRequest): HistoryAnswer {
    const start = Math.max(0, from ?? this.lines.length - count)
    return {
      pane: "%1", left: 0, top: 0, width: 80, height: this.height, alternate: false, program_mouse: false,
      tmux_mouse: true, mode: false, size: this.lines.length - this.height, limit: this.limit, from: start,
      rows: this.lines.slice(start, start + count), checked: check + checks > this.lines.length ? [] : this.lines.slice(check, check + checks),
    }
  }
}

const load = (history: History, pane: Pane, top: number, bottom: number) => {
  const got: string[] = []
  for (let i = 0; i < 50; i++) {
    const gap = history.missing(top, bottom)
    if (!gap) return got
    const answer = pane.ask(history.request(gap.from, gap.rows.length))
    if (history.agrees(answer)) for (const added of history.accept(answer)) got.push(`${added.from}: ${added.rows[0]} (${added.rows.length})`)
  }
  throw new Error("never ends")
}

describe("the history that was read", () => {
  it("asks only for what comes into view, a piece at a time", () => {
    const pane = new Pane().print(1, 900)
    const history = new History(pane.ask({ count: 60 }))
    expect([history.total, history.screen]).toEqual([900, 890])
    expect(history.missing(850, 900)).toBeNull()
    expect(load(history, pane, 820, 860)).toEqual([`540: line 541 (${PIECE})`])
    // Straight to the top, as when dragging the scroll bar.
    expect(load(history, pane, 0, 30)).toEqual(["0: line 1 (30)"])
    expect(load(history, pane, 0, 900)).toEqual(["240: line 241 (300)", "30: line 31 (210)"])
  })

  it("follows the rows when tmux drops the oldest ones", () => {
    const pane = new Pane().print(1, 900)
    const history = new History(pane.ask({ count: 60 }))
    pane.print(901, 1250)
    expect(load(history, pane, 400, 500)).toEqual(["300: line 301 (200)"])
    // What tmux no longer has is not asked for again.
    load(history, pane, 0, 900)
    expect(history.missing(0, 900)).toBeNull()
    expect(history.lost).toBe(false)
  })

  it("stops when the history was cleared", () => {
    const pane = new Pane().print(1, 900)
    const history = new History(pane.ask({ count: 60 }))
    pane.clear()
    expect(load(history, pane, 0, 900)).toEqual([])
    expect(history.lost).toBe(true)
  })

  it("goes on with what came while reading", () => {
    const pane = new Pane().print(1, 900)
    const history = new History(pane.ask({ count: 60 }))
    pane.print(901, 960)
    const now = pane.ask({ ...history.request(890, 1), peek: true })
    expect(history.agrees(now)).toBe(true)
    expect(history.growth(now)).toBe(60)
    expect(history.extend(now)).toBe(890)
    expect(load(history, pane, 880, 960)).toEqual(["890: line 891 (70)"])
    expect(history.total).toBe(960)
  })

  it("knows who scrolls", () => {
    const answer = new Pane().print(1, 20).ask({ count: 1 })
    expect(scroller(answer)).toBe("history")
    expect(scroller({ ...answer, alternate: true })).toBe("arrows")
    expect(scroller({ ...answer, alternate: true, program_mouse: true })).toBe("mouse")
    expect(scroller({ ...answer, program_mouse: true, tmux_mouse: false })).toBe("history")
    // A full-screen Claude Code in a session with tmux's mouse off.
    expect(scroller({ ...answer, alternate: true, program_mouse: true, tmux_mouse: false })).toBe("mouse")
    expect(scroller({ ...answer, mode: true })).toBe("mouse")
    expect(scroller({ ...answer, mode: true, tmux_mouse: false })).toBe("arrows")
  })

  it("refuses an answer of another shape", () => {
    const answer = { ...new Pane().print(1, 20).ask({ count: 1 }) } as Record<string, unknown>
    expect(parseHistory(answer)).not.toBeNull()
    for (const bad of [{ rows: [1] }, { size: -1 }, { from: 1.5 }, { height: 0 }, { alternate: 1 }, { pane: null }]) {
      expect(parseHistory({ ...answer, ...bad })).toBeNull()
    }
  })
})
