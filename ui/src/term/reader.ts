// Scrolling a terminal freely. Its pane is an ordinary element that the
// browser scrolls by itself (wheel, finger with its momentum, scroll bar),
// from the first movement on: the live rows are at its end, and the history
// is above. tmux keeps that history, so its rows are asked for as they come
// into view; without tmux they are the emulator's own.
//
// While the person reads, the pane stands still. Reaching the end, or typing,
// goes back to the live screen.
//
// A program that scrolls by itself (full screen, or with the mouse) gets the
// scroll instead. The browser has to know which it is before a finger moves,
// so it is asked in advance, and corrected when it was wrong.

import { History, PIECE, scroller, type HistoryAnswer, type HistoryRequest, type Scroller } from "../history"
import { arrowKeys, Steps, Swipe, wheelPixels, wheelReports } from "../scroll"
import type { Emulator, Line } from "./emulator"
import { Rows, type Painter, type Rect } from "./view"

/** What scrolls is asked again after a pause: a program may have started. */
const FORGET_AFTER = 800
/** Output that ended may have changed it too; not more often than this. */
const SETTLED_AFTER = 700
const SETTLED_EVERY = 2000
/** After a failure, a swipe is not another one. */
const REST_AFTER_ERROR = 5000
/** Lines for each wheel turn that a program gets. */
const LINES_PER_TURN = 3
/** Rows to scroll into before tmux says how many there are. */
const ROOM = 300

export interface ReaderOptions {
  root: HTMLElement
  emulator: Emulator
  painter: Painter
  /** Reads tmux's history. Without it the emulator has its own. */
  ask?: (request: HistoryRequest) => Promise<HistoryAnswer>
  /** An agent runs here: its arrow keys go through what was written before. */
  agent(): boolean
  program(): string
  send(data: string): void
  onReading(reading: boolean): void
  onError(error: Error): void
}

interface Reading {
  /** tmux's rows, once they came. */
  history: History | null
  /** The emulator's, as they were. */
  lines: Line[] | null
  passed: number
  dirty: boolean
  loading: boolean
  last: number
}

export class Reader {
  readonly element = document.createElement("div")
  private readonly space = document.createElement("div")
  private readonly live: Rows
  private readonly options: ReaderOptions
  private readonly ask: ReaderOptions["ask"]
  private readonly steps = new Steps()
  /** The pane that scrolls; the whole screen until tmux says. */
  private pane: Rect
  private owner: Scroller
  private size = 0
  /** Output came since `size` was asked. */
  private grown = true
  private reading: Reading | null = null
  private asking = false
  private askedAt = -Infinity
  /** When a program last got the scroll. */
  private usedAt = -Infinity
  /** What was scrolled before knowing who takes it. */
  private waiting: { pixels: number; x: number; y: number } | null = null
  private failedAt = -Infinity
  private settled = 0
  private frame = 0
  private glide = 0
  private gone = false
  private fingers = new AbortController()

  constructor(options: ReaderOptions) {
    this.options = options
    const { ask, emulator, painter } = options
    // One question at a time.
    let last: Promise<unknown> = Promise.resolve()
    this.ask = ask && ((request) => {
      const answer = last.then(() => ask(request))
      last = answer.catch(() => undefined)
      return answer
    })
    this.owner = "history"
    this.pane = { left: 0, top: 0, width: emulator.cols, height: emulator.rows }
    const { element, space } = this
    element.className = "scrollback"
    element.tabIndex = -1
    element.setAttribute("role", "region")
    element.setAttribute("aria-label", "Terminal screen and history")
    space.className = "scrollback-space"
    const live = document.createElement("div")
    live.className = "scrollback-live"
    space.append(live)
    element.append(space)
    this.live = new Rows(live, painter)
    options.root.append(element)
    this.listen()
    this.place()
  }

  get active(): boolean {
    return this.reading !== null
  }

  get programHasMouse(): boolean {
    return this.owner === "mouse"
  }

  /** Whether a point of the page is in the pane that this shows. */
  covers(x: number, y: number): boolean {
    const { col, row } = this.cellAt(x, y)
    const { left, top, width, height } = this.pane
    return col >= left && col < left + width && row >= top && row < top + height
  }

  /** The part of the screen that this shows. */
  get rect(): Rect {
    return this.pane
  }

  /** Draws the live rows, unless they are being read. */
  draw(): void {
    const { emulator } = this.options
    if (!this.ask) this.owner = emulator.modes.mouse !== "none" ? "mouse" : emulator.alternate ? "arrows" : "history"
    if (this.reading) return
    this.place()
    const { left, top, width, height } = this.pane
    this.live.draw(emulator.lines.slice(top, top + height), left, left + width)
  }

  /** The font has another size. */
  repaint(): void {
    this.live.clear()
    this.draw()
  }

  /** Output came: what is being read is no longer the latest. */
  touched(): void {
    this.grown = true
    if (this.reading) this.reading.dirty = true
    if (!this.ask) return
    clearTimeout(this.settled)
    this.settled = window.setTimeout(() => this.look(), Math.max(SETTLED_AFTER, this.askedAt + SETTLED_EVERY - performance.now()))
  }

  /** Asks who scrolls, and how much there is, without reading it. */
  look(at: { col: number; row: number } = this.middle()): void {
    const now = performance.now()
    const { root } = this.options
    if (!this.ask || this.asking || this.reading || this.gone || !root.clientWidth || document.hidden) return
    if (now - this.failedAt < REST_AFTER_ERROR) return
    this.asking = true
    this.askedAt = now
    this.ask({ ...at, count: 1, peek: true })
      .then((answer) => this.learn(answer))
      // Whoever scrolls will see why.
      .catch(() => undefined)
      .finally(() => {
        this.asking = false
        this.waiting = null
      })
  }

  private middle(): { col: number; row: number } {
    const { left, top, width, height } = this.pane
    return { col: left + Math.floor(width / 2), row: top + Math.floor(height / 2) }
  }

  private learn(answer: HistoryAnswer): void {
    if (this.gone) return
    this.owner = scroller(answer)
    this.size = answer.size
    this.grown = false
    // In the middle of a gesture that this program should have had.
    if (this.reading && this.owner !== "history") return this.handOver()
    if (this.reading) return
    this.pane = this.within(answer)
    this.draw()
    const { waiting } = this
    this.waiting = null
    if (!waiting) return
    if (this.owner === "history") this.element.scrollTop += waiting.pixels
    else this.handTo(this.owner, waiting.pixels, waiting.x, waiting.y)
  }

  /** Scrolls what the browser did not: a program, or what it left. */
  private scrollBy(pixels: number, x: number, y: number): void {
    const now = performance.now()
    // It may be another program by now, or none.
    if (this.ask && this.owner !== "history" && this.grown && now - this.usedAt > FORGET_AFTER) {
      this.look(this.cellAt(x, y))
      if (!this.asking) return
      this.waiting = { pixels: (this.waiting?.pixels ?? 0) + pixels, x, y }
    } else if (this.owner === "history") this.element.scrollTop += pixels
    else this.handTo(this.owner, pixels, x, y)
  }

  private handTo(owner: Scroller, pixels: number, x: number, y: number): void {
    this.usedAt = performance.now()
    this.toProgram(owner, pixels, x, y)
  }

  private within({ left, top, width, height }: Rect): Rect {
    const { cols, rows } = this.options.emulator
    const x = Math.min(left, cols - 1)
    const y = Math.min(top, rows - 1)
    return { left: x, top: y, width: Math.min(width, cols - x), height: Math.min(height, rows - y) }
  }

  private place(): void {
    const { root, painter: { cell }, emulator } = this.options
    const { left, top, width, height } = this.pane
    const { element } = this
    // The scroll bar goes beside the last column, where there is room for it.
    const right = left + width >= emulator.cols ? Math.max(0, root.clientWidth - (left + width) * cell.width) : 0
    const wanted = {
      left: `${left * cell.width}px`, top: `${top * cell.height}px`,
      width: `${width * cell.width + Math.min(right, 14)}px`, height: `${height * cell.height}px`,
    }
    for (const [name, value] of Object.entries(wanted)) {
      if (element.style.getPropertyValue(name) !== value) element.style.setProperty(name, value)
    }
    const scrolls = this.owner === "history"
    element.classList.toggle("scrolls", scrolls)
    element.classList.toggle("bar", right >= 8)
    root.classList.toggle("program", !scrolls)
    if (!this.reading) this.resizeSpace(this.above() + height)
  }

  private above(): number {
    if (this.owner !== "history") return 0
    if (!this.ask) return this.options.emulator.scrollback.length
    return this.size + (this.grown ? ROOM : 0)
  }

  private resizeSpace(rows: number): void {
    const height = `${rows * this.options.painter.cell.height}px`
    if (this.space.style.height !== height) this.space.style.height = height
  }

  // ---- Reading.

  private scrolled(): void {
    const { element } = this
    // From the end, up: Safari may bounce past it.
    const up = Math.max(0, -element.scrollTop)
    if (!this.reading) {
      if (up < 1 || this.owner !== "history") return
      if (this.ask && performance.now() - this.failedAt < REST_AFTER_ERROR) {
        this.element.scrollTop = 0
        return
      }
      this.start()
    }
    const reading = this.reading!
    const down = up < reading.last
    reading.last = up
    if (down && up < 1) {
      void this.finish(reading)
      return
    }
    cancelAnimationFrame(this.frame)
    this.frame = requestAnimationFrame(() => void this.load(reading))
  }

  private start(): void {
    const { emulator, onReading, onError } = this.options
    const reading: Reading = { history: null, lines: null, passed: emulator.passed, dirty: false, loading: false, last: 0 }
    this.reading = reading
    onReading(true)
    if (!this.ask) {
      reading.lines = [...emulator.scrollback, ...emulator.lines]
      return
    }
    this.ask({ ...this.middle(), count: Math.min(1000, this.pane.height + PIECE), peek: false })
      .then((answer) => {
        if (this.reading !== reading) return
        this.askedAt = performance.now()
        this.size = answer.size
        this.grown = false
        this.owner = scroller(answer)
        if (this.owner !== "history") return this.handOver()
        const pane = this.within(answer)
        const same = (["left", "top", "width", "height"] as const).every((key) => pane[key] === this.pane[key])
        this.pane = pane
        this.place()
        reading.history = new History(answer)
        this.resizeSpace(reading.history.total)
        // The answer has the screen too, from the same moment as the rest.
        this.live.element.hidden = true
        this.insert(answer.from, this.options.painter.rows(answer.rows, this.options.program(), answer.size - answer.from))
        if (!answer.size || !same) return this.close()
        void this.load(reading)
      })
      .catch((error: Error) => {
        if (this.reading !== reading) return
        this.failedAt = performance.now()
        this.close()
        onError(error)
      })
  }

  /** It was the program's to scroll: gets what was moved until now. */
  private handOver(): void {
    const moved = this.element.scrollTop
    const { root } = this.options
    const box = root.getBoundingClientRect()
    this.close()
    this.place()
    if (this.owner !== "history") this.handTo(this.owner, moved, box.left + box.width / 2, box.top + box.height / 2)
  }

  private insert(from: number, rows: HTMLElement[]): void {
    // Each prompt sticks within its own answer. A fetched chunk can start
    // mid-answer, so join contiguous fragments even when loaded out of order.
    const next = this.blocks().find(block => Number(block.dataset.from) > from) ?? this.live.element
    const previous = next.previousElementSibling as HTMLElement | null
    let block = previous && Number(previous.dataset.from) + previous.childElementCount === from
      ? previous : null
    for (const row of rows) {
      if (!block || row.classList.contains("scrollback-prompt")) {
        block = document.createElement("div")
        block.className = "scrollback-rows"
        block.dataset.from = String(from)
        block.style.top = `${from * this.options.painter.cell.height}px`
        this.space.insertBefore(block, next)
      }
      block.append(row)
      from++
    }
    if (block && Number(next.dataset.from) === from &&
        !next.firstElementChild?.classList.contains("scrollback-prompt")) {
      block.append(...Array.from(next.children))
      next.remove()
    }
  }

  private blocks(): HTMLElement[] {
    return [...this.space.children].filter((block) => block !== this.live.element) as HTMLElement[]
  }

  /** The first row in view, counted from the oldest. */
  private topRow(): number {
    const { element, space } = this
    return Math.floor((space.clientHeight - element.clientHeight + element.scrollTop) / this.options.painter.cell.height)
  }

  private async load(reading: Reading): Promise<void> {
    if (this.reading !== reading) return
    if (reading.lines) return this.loadOwn(reading.lines)
    const { history } = reading
    if (reading.loading || !history || !this.ask) return
    reading.loading = true
    try {
      while (this.reading === reading) {
        const top = this.topRow()
        const { height } = this.pane
        // What is seen first, then a screen more on both sides.
        const gap = history.missing(top, top + height + 1) ?? history.missing(top - height, top + 2 * height)
        if (!gap) return
        const answer = await this.ask(history.request(gap.from, gap.rows.length))
        if (this.reading !== reading) return
        if (scroller(answer) !== "history") return this.close()
        if (!history.agrees(answer)) continue
        const added = history.accept(answer)
        // Nothing of what was asked: too much output just now. Not in a loop.
        if (!added.length) return
        for (const { from, rows } of added) this.insert(from, this.options.painter.rows(rows, this.options.program(), history.screen - from))
      }
    } catch (error) {
      if (this.reading === reading) this.options.onError(error as Error)
    } finally {
      reading.loading = false
    }
  }

  private loadOwn(lines: Line[]): void {
    const top = this.topRow()
    const { painter, emulator } = this.options
    const last = Math.min(lines.length - emulator.rows, top + 2 * this.pane.height)
    const first = Math.max(0, top - this.pane.height)
    const step = 50
    // Inserting a chunk can move rows between blocks. Snapshot their ranges
    // before loading, so a merged chunk is never inserted a second time.
    const ranges = this.blocks().map(block => ({
      start: Number(block.dataset.from), count: block.childElementCount,
    }))
    const program = this.options.program()
    for (let from = Math.floor(first / step) * step; from < last; from += step) {
      if (ranges.some(({ start, count }) => start <= from && from < start + count)) continue
      this.insert(from, lines.slice(from, Math.min(from + step, lines.length - emulator.rows)).map((line) => painter.historyLine(line, program)))
    }
  }

  /** At the end: the live screen, unless rows in between would be skipped. */
  private async finish(reading: Reading): Promise<void> {
    const { emulator, painter } = this.options
    if (!reading.dirty) return this.close()
    if (reading.lines) {
      const total = emulator.scrollback.length + emulator.lines.length
      const grown = emulator.passed - reading.passed
      if (grown <= this.pane.height || emulator.alternate) return this.close()
      this.close(false)
      this.resizeSpace(total)
      this.element.scrollTop = -grown * painter.cell.height
      return
    }
    const { history } = reading
    if (!history || !this.ask) return this.close()
    if (reading.loading) return
    reading.loading = true
    let more = false
    try {
      const answer = await this.ask({ ...history.request(history.screen, 1), peek: false })
      if (this.reading !== reading) return
      const grown = history.growth(answer)
      if (scroller(answer) !== "history" || !history.agrees(answer) || grown <= this.pane.height) return this.close()
      reading.dirty = false
      this.cut(history.extend(answer))
      this.resizeSpace(history.total)
      reading.last = grown * painter.cell.height
      this.element.scrollTop = -reading.last
      more = true
    } catch {
      if (this.reading === reading) this.close()
    } finally {
      reading.loading = false
      if (more) void this.load(reading)
    }
  }

  /** Takes the rows from `from` on off the page. */
  private cut(from: number): void {
    for (const block of this.blocks()) {
      const keep = from - Number(block.dataset.from)
      if (keep <= 0) block.remove()
      else while (block.children.length > keep) block.lastElementChild!.remove()
    }
  }

  /** Back to the live screen. */
  close(toEnd = true): void {
    this.stopGlide()
    if (!this.reading) return
    this.reading = null
    cancelAnimationFrame(this.frame)
    for (const block of this.blocks()) block.remove()
    this.live.element.hidden = false
    if (toEnd) this.element.scrollTop = 0
    this.draw()
    this.options.onReading(false)
  }

  /** Scrolls by a part of the screen, up when negative. */
  page(part: number): void {
    const pixels = part * this.pane.height * this.options.painter.cell.height
    const box = this.element.getBoundingClientRect()
    if (this.owner === "history") this.element.scrollTop += pixels
    else this.scrollBy(pixels, box.left + 1, box.top + 1)
  }

  /** The screen has another size, by so many columns and rows. */
  resized(cols: number, rows: number): void {
    const { pane } = this
    // Other columns wrap the rows anew. Other rows (a phone's keyboard) only
    // show more or less of them.
    if (cols) this.close()
    this.pane = this.within({ ...pane, width: Math.max(1, pane.width + cols), height: Math.max(1, pane.height + rows) })
    this.place()
    this.grown = true
    this.touched()
  }

  // ---- What a program gets.

  /** The cell at a point of the page. */
  cellAt(x: number, y: number): { col: number; row: number } {
    const { root, painter: { cell }, emulator } = this.options
    const box = root.getBoundingClientRect()
    const within = (value: number, most: number) => Math.max(0, Math.min(most - 1, Math.floor(value)))
    return { col: within((x - box.left) / cell.width, emulator.cols), row: within((y - box.top) / cell.height, emulator.rows) }
  }

  private toProgram(is: Scroller, pixels: number, x: number, y: number): void {
    const { painter: { cell }, emulator, send } = this.options
    if (is === "arrows" && this.options.agent()) {
      const pages = this.steps.take(pixels, (cell.height * this.pane.height) / 2, 5)
      if (pages) send((pages < 0 ? "\x1b[5~" : "\x1b[6~").repeat(Math.abs(pages)))
      return
    }
    if (is === "arrows") {
      const keys = arrowKeys(this.steps.take(pixels, cell.height, 30), emulator.modes.applicationCursor)
      if (keys) send(keys)
      return
    }
    const { col, row } = this.cellAt(x, y)
    const reports = wheelReports(this.steps.take(pixels, cell.height * LINES_PER_TURN, 10), col, row)
    if (reports) send(reports)
  }

  private stopGlide(): void {
    cancelAnimationFrame(this.glide)
    this.glide = 0
  }

  private lookAgain(x: number, y: number): void {
    const at = this.cellAt(x, y)
    if (!this.covers(x, y) || (this.grown && performance.now() - this.askedAt > FORGET_AFTER)) this.look(at)
  }

  private listen(): void {
    const { root, painter, emulator } = this.options
    const { signal } = this.fingers
    this.element.addEventListener("scroll", () => this.scrolled(), { passive: true, signal })
    root.addEventListener("pointermove", (event) => this.lookAgain(event.clientX, event.clientY), { passive: true, signal })
    root.addEventListener("wheel", (event) => {
      if (event.ctrlKey || Math.abs(event.deltaX) > Math.abs(event.deltaY)) return
      this.stopGlide()
      this.lookAgain(event.clientX, event.clientY)
      const { height } = painter.cell
      const { clientX: x, clientY: y } = event
      const pixels = wheelPixels(event, height, height * emulator.rows)
      if (this.owner !== "history") {
        event.preventDefault()
        this.scrollBy(pixels, x, y)
      } else if (this.asking && pixels > 0 && !this.reading) {
        // At the end the browser has nothing to scroll; a program might.
        this.waiting = { pixels: (this.waiting?.pixels ?? 0) + pixels, x, y }
      }
    }, { passive: false, signal })

    let finger: { id: number; x: number; y: number; startX: number; startY: number; vertical: boolean | null; swipe: Swipe } | null = null
    root.addEventListener("touchstart", (event) => {
      this.stopGlide()
      finger = null
      if (event.touches.length !== 1) return
      const { identifier: id, clientX: x, clientY: y } = event.touches[0]
      this.lookAgain(x, y)
      if (this.owner === "history") return
      finger = { id, x, y, startX: x, startY: y, vertical: null, swipe: new Swipe() }
      finger.swipe.move(event.timeStamp, y)
      // The rest of the gesture goes to what was touched, also once that is
      // off the page: a program that draws a lot replaces it at any moment.
      const touched = event.target as Element
      const over = new AbortController()
      signal.addEventListener("abort", () => over.abort(), { signal: over.signal })
      touched.addEventListener("touchmove", (event) => move(event as TouchEvent), { passive: false, signal: over.signal })
      for (const name of ["touchend", "touchcancel"]) {
        touched.addEventListener(name, (event) => {
          if ((event as TouchEvent).touches.length === 0) over.abort()
          lift(event as TouchEvent)
        }, { passive: false, signal: over.signal })
      }
    }, { passive: true, signal })
    const move = (event: TouchEvent) => {
      const touch = finger && [...event.changedTouches].find(({ identifier }) => identifier === finger!.id)
      if (!finger || !touch) return
      if (finger.vertical === null) {
        const across = Math.abs(touch.clientX - finger.startX)
        const along = Math.abs(touch.clientY - finger.startY)
        if (Math.max(across, along) < 6) return
        finger.vertical = along > across
      }
      if (!finger.vertical) return
      if (event.cancelable) event.preventDefault()
      finger.swipe.move(event.timeStamp, touch.clientY)
      const moved = finger.y - touch.clientY
      finger.y = touch.clientY
      this.scrollBy(moved, finger.x, finger.y)
    }
    const lift = (event: TouchEvent) => {
      const lifted = finger
      finger = null
      if (!lifted?.vertical || event.type === "touchcancel") return
      // Not a tap.
      if (event.cancelable) event.preventDefault()
      let speed = -lifted.swipe.speed(event.timeStamp)
      let last = performance.now()
      const step = (now: number) => {
        const passed = Math.min(64, now - last)
        last = now
        speed *= 0.998 ** passed
        if (Math.abs(speed) < 0.02) return
        this.scrollBy(speed * passed, lifted.x, lifted.y)
        this.glide = requestAnimationFrame(step)
      }
      if (Math.abs(speed) > 0.1) this.glide = requestAnimationFrame(step)
    }
  }

  dispose(): void {
    this.gone = true
    this.fingers.abort()
    this.close()
    clearTimeout(this.settled)
    this.element.remove()
  }
}
