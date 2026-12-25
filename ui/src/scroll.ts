// Small sums for scrolling a terminal, without the DOM.

/** Wheel movement in pixels, down positive; a line is as in browsers' pages. */
export function wheelPixels(event: Pick<WheelEvent, "deltaY" | "deltaMode">, cell: number, height: number): number {
  if (event.deltaMode === 1) return event.deltaY * cell
  if (event.deltaMode === 2) return event.deltaY * height
  return event.deltaY
}

/** Turns pixels into whole steps, and keeps the rest for the next time. */
export class Steps {
  private rest = 0
  take(pixels: number, step: number, most: number): number {
    if (Math.sign(pixels) !== Math.sign(this.rest)) this.rest = 0
    this.rest += pixels
    const steps = Math.trunc(this.rest / step)
    this.rest -= steps * step
    return Math.max(-most, Math.min(most, steps))
  }
}

export const arrowKeys = (lines: number, application: boolean): string =>
  `\x1b${application ? "O" : "["}${lines < 0 ? "A" : "B"}`.repeat(Math.abs(lines))

/** Wheel turns as SGR mouse reports; `col` and `row` count from 0. */
export const wheelReports = (turns: number, col: number, row: number): string =>
  `\x1b[<${turns < 0 ? 64 : 65};${col + 1};${row + 1}M`.repeat(Math.abs(turns))

/** A finger's speed as it lifts, in pixels per millisecond. */
export class Swipe {
  private moves: { at: number; y: number }[] = []
  move(at: number, y: number): void {
    this.moves.push({ at, y })
    while (this.moves.length > 2 && at - this.moves[0].at > 100) this.moves.shift()
  }
  speed(at: number): number {
    const first = this.moves[0]
    const last = this.moves.at(-1)
    if (!first || !last || at - last.at > 60 || last.at === first.at) return 0
    return (last.y - first.y) / (last.at - first.at)
  }
}
