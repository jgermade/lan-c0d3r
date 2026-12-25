// Scrolling a terminal freely. tmux keeps the history, so the live screen has
// none: scrolling up lays the history over the pane, at the very same rows, as
// an ordinary page element that the browser scrolls by itself (wheel, finger
// with its momentum, scroll bar, selection). Only the rows that come into view
// are asked for. Reaching the end, or typing, goes back to the live screen.
//
// A full-screen program has no history: it gets the scroll itself.

import type { Terminal } from "@xterm/xterm"
import { parseRows, splitCells, type Piece } from "./ansi"
import { History, PIECE, scroller, type HistoryAnswer, type HistoryRequest, type Scroller } from "./history"
import { arrowKeys, Steps, Swipe, wheelPixels, wheelReports } from "./scroll"
import { withCtrl } from "./touchKeys"

/** What scrolls is asked again after a pause: a program may have started. */
const FORGET_AFTER = 800
/** After a failure, a swipe is not another one. */
const REST_AFTER_ERROR = 5000
/** Lines for each wheel turn that a program gets. */
const LINES_PER_TURN = 3

export interface ScrollbackOptions {
  term: Terminal
  /** Holds the terminal; the history goes in it, over the screen. */
  host: HTMLElement
  theme: { foreground: string; background: string }
  /** Reads tmux's history. Without it the terminal keeps its own. */
  ask?: (request: HistoryRequest) => Promise<HistoryAnswer>
  send(data: string): void
  /** The history is open or not. */
  onReading(reading: boolean): void
  onError(error: Error): void
}

export interface Scrollback {
  /** Output came: what is being read is no longer the latest. */
  touched(): void
  /** Back to the live screen. */
  close(): void
  resized(): void
  /** Scrolls by a part of the screen, up when negative. */
  page(part: number): void
  dispose(): void
}

interface Open {
  history: History
  element: HTMLElement
  space: HTMLElement
  cell: { width: number; height: number }
  /** Rows of the pane, and of the terminal when it opened. */
  height: number
  termRows: number
  cols: number
  dirty: boolean
  last: number
  loading: boolean
}

export function scrollback({ term, host, theme, ask, send, onReading, onError }: ScrollbackOptions): Scrollback {
  let open: Open | null = null
  let gone = false
  // The scroll that waits to know who takes it, and who took the last one.
  let waiting: { pixels: number } | null = null
  let owner: { is: Scroller | "nothing"; at: number } | null = null
  let failedAt = -Infinity
  let glide = 0
  const steps = new Steps()

  const screen = () => term.element!.querySelector<HTMLElement>(".xterm-screen")!
  const cellSize = () => {
    const box = screen().getBoundingClientRect()
    return { width: box.width / term.cols, height: box.height / term.rows }
  }
  const cellAt = (x: number, y: number) => {
    const box = screen().getBoundingClientRect()
    const cell = cellSize()
    const within = (value: number, most: number) => Math.max(0, Math.min(most - 1, Math.floor(value)))
    return { col: within((x - box.left) / cell.width, term.cols), row: within((y - box.top) / cell.height, term.rows) }
  }

  const toProgram = (is: "mouse" | "arrows", pixels: number, x: number, y: number) => {
    const { height } = cellSize()
    if (is === "arrows") return send(arrowKeys(steps.take(pixels, height, 30), term.modes.applicationCursorKeysMode))
    const { col, row } = cellAt(x, y)
    send(wheelReports(steps.take(pixels, height * LINES_PER_TURN, 10), col, row))
  }

  /** A terminal without tmux: xterm.js has its history, or its program scrolls. */
  const scrollOwn = (pixels: number, x: number, y: number) => {
    if (term.modes.mouseTrackingMode !== "none") toProgram("mouse", pixels, x, y)
    else if (term.buffer.active.type === "alternate") toProgram("arrows", pixels, x, y)
    else term.scrollLines(steps.take(pixels, cellSize().height, 1000))
  }

  const scrollBy = (pixels: number, x: number, y: number): void => {
    if (!pixels || gone) return
    if (!ask) return scrollOwn(pixels, x, y)
    if (open) {
      open.element.scrollTop += pixels
      return
    }
    if (waiting) {
      waiting.pixels += pixels
      return
    }
    const now = performance.now()
    if (now - failedAt < REST_AFTER_ERROR) return
    if (owner && now - owner.at < FORGET_AFTER) {
      if (owner.is === "mouse" || owner.is === "arrows") {
        owner.at = now
        return toProgram(owner.is, pixels, x, y)
      }
      // The live screen is the end, or there is nothing above it.
      if (pixels > 0 || owner.is === "nothing") {
        owner.at = now
        return
      }
    }
    const mine = (waiting = { pixels })
    ask({ ...cellAt(x, y), count: Math.min(1000, term.rows + PIECE), peek: pixels > 0 })
      .then((answer) => {
        if (waiting !== mine || gone) return
        waiting = null
        const is = scroller(answer)
        owner = { is: is === "history" && !answer.size ? "nothing" : is, at: performance.now() }
        if (is !== "history") toProgram(is, mine.pixels, x, y)
        else if (mine.pixels < 0 && answer.size && answer.rows.length) show(answer, mine.pixels)
      })
      .catch((error: Error) => {
        if (waiting !== mine) return
        waiting = null
        stopGlide()
        failedAt = performance.now()
        onError(error)
      })
  }

  const draw = (pieces: Piece[], cell: number): HTMLElement => {
    const row = document.createElement("div")
    for (const piece of pieces) {
      const span = document.createElement("span")
      const { style } = span
      if (piece.fg) style.color = piece.fg
      if (piece.bg) style.backgroundColor = piece.bg
      if (piece.bold) style.fontWeight = "bold"
      if (piece.italic) style.fontStyle = "italic"
      if (piece.dim) style.opacity = "0.5"
      const lines = [piece.underline && "underline", piece.strike && "line-through"].filter(Boolean)
      if (lines.length) style.textDecoration = lines.join(" ")
      for (const { text, cells } of splitCells(piece.text)) {
        if (!cells) span.append(text)
        else {
          const box = document.createElement("span")
          box.className = "cell"
          box.style.width = `${cells * cell}px`
          box.textContent = text
          span.append(box)
        }
      }
      row.append(span)
    }
    return row
  }

  const place = (view: Open, from: number, rows: string[]) => {
    const block = document.createElement("div")
    block.className = "scrollback-rows"
    block.dataset.from = String(from)
    block.style.top = `${from * view.cell.height}px`
    for (const pieces of parseRows(rows, theme)) {
      const row = draw(pieces, view.cell.width)
      row.style.height = `${view.cell.height}px`
      block.append(row)
    }
    // In order, so that a selection over several of them is too.
    const next = [...view.space.children].find((other) => Number((other as HTMLElement).dataset.from) > from)
    view.space.insertBefore(block, next ?? null)
  }

  const resizeSpace = (view: Open) => {
    view.space.style.height = `${view.history.total * view.cell.height}px`
  }

  const show = (answer: HistoryAnswer, pixels: number) => {
    const cell = cellSize()
    const element = document.createElement("div")
    element.className = "scrollback"
    element.tabIndex = -1
    element.setAttribute("role", "region")
    element.setAttribute("aria-label", "Terminal history")
    const space = document.createElement("div")
    space.style.position = "relative"
    element.append(space)
    const box = screen().getBoundingClientRect()
    const around = host.getBoundingClientRect()
    const left = box.left - around.left + host.scrollLeft + answer.left * cell.width
    const width = answer.width * cell.width
    // The scroll bar goes beside the last column where there is room for it.
    const right = answer.left + answer.width >= term.cols ? Math.max(0, host.scrollWidth - left - width) : 0
    Object.assign(element.style, {
      left: `${left}px`,
      top: `${box.top - around.top + answer.top * cell.height}px`,
      width: `${width + Math.min(right, 14)}px`,
      height: `${answer.height * cell.height}px`,
      color: theme.foreground,
      fontFamily: String(term.options.fontFamily),
      fontSize: `${term.options.fontSize}px`,
      lineHeight: `${cell.height}px`,
    })
    const history = new History(answer)
    const view: Open = {
      history, element, space, cell, height: answer.height, termRows: term.rows, cols: term.cols,
      dirty: false, last: 0, loading: false,
    }
    host.append(element)
    // The font's own width is not quite the grid's.
    const probe = document.createElement("span")
    probe.textContent = "W".repeat(50)
    space.append(probe)
    element.style.letterSpacing = `${cell.width - probe.getBoundingClientRect().width / 50}px`
    probe.remove()
    resizeSpace(view)
    place(view, answer.from, answer.rows)
    open = view
    element.scrollTop = element.scrollHeight
    view.last = element.scrollTop
    listen(view)
    element.scrollTop += pixels
    onReading(true)
  }

  const load = async (view: Open): Promise<void> => {
    if (view.loading || !ask) return
    view.loading = true
    try {
      while (open === view) {
        const { element, cell, history } = view
        const top = Math.floor(element.scrollTop / cell.height)
        // What is seen first, then a screen more on both sides.
        const gap = history.missing(top, top + view.height + 1) ?? history.missing(top - view.height, top + 2 * view.height)
        if (!gap) return
        const answer = await ask(history.request(gap.from, gap.rows.length))
        if (open !== view) return
        if (scroller(answer) !== "history") return close()
        if (!history.agrees(answer)) continue
        const added = history.accept(answer)
        // Nothing of what was asked: too much output just now. Not in a loop.
        if (!added.length) return
        for (const { from, rows } of added) place(view, from, rows)
      }
    } catch (error) {
      if (open === view) onError(error as Error)
    } finally {
      view.loading = false
    }
  }

  /** At the end: the live screen, unless rows in between would be skipped. */
  const finish = async (view: Open): Promise<void> => {
    if (!view.dirty || !ask) return close()
    if (view.loading) return
    view.loading = true
    let more = false
    try {
      const answer = await ask({ ...view.history.request(view.history.screen, 1), peek: false })
      if (open !== view) return
      if (scroller(answer) !== "history" || !view.history.agrees(answer)) return close()
      if (view.history.growth(answer) <= view.height) return close()
      view.dirty = false
      cut(view, view.history.extend(answer))
      resizeSpace(view)
      more = true
    } catch {
      close()
    } finally {
      view.loading = false
      if (more) void load(view)
    }
  }

  /** Takes the rows from `from` on off the page. */
  const cut = (view: Open, from: number) => {
    for (const block of [...view.space.children] as HTMLElement[]) {
      const keep = from - Number(block.dataset.from)
      if (keep <= 0) block.remove()
      else while (block.children.length > keep) block.lastElementChild!.remove()
    }
  }

  const listen = (view: Open) => {
    const { element } = view
    let frame = 0
    element.addEventListener("scroll", () => {
      const down = element.scrollTop > view.last
      view.last = element.scrollTop
      if (down && element.scrollTop + element.clientHeight >= element.scrollHeight - 1) {
        void finish(view)
        return
      }
      cancelAnimationFrame(frame)
      frame = requestAnimationFrame(() => void load(view))
    }, { passive: true })
    // The terminal takes the focus on a click, which would undo a selection.
    element.addEventListener("click", (event) => event.stopPropagation())
    element.addEventListener("keydown", (event) => typed(event))
    element.addEventListener("paste", (event) => {
      const text = event.clipboardData?.getData("text/plain")
      event.preventDefault()
      close()
      term.focus()
      if (text) term.paste(text)
    })
  }

  // The history has the focus after a click in it. Typing goes to the
  // terminal; the keys that scroll a page scroll this one.
  const typed = (event: KeyboardEvent) => {
    if (event.isComposing || event.metaKey || (event.ctrlKey && event.altKey)) return
    let bytes: string | null = null
    if (event.ctrlKey) {
      const copies = event.key.toLowerCase() === "c" && !document.getSelection()?.isCollapsed
      if (copies || event.shiftKey || event.key.toLowerCase() === "v" || event.key.length !== 1) return
      bytes = withCtrl(event.key)
      if (bytes === event.key) return
    } else if (event.key === "Escape") bytes = ""
    else if (event.key === "Enter") bytes = "\r"
    else if (event.key === "Backspace") bytes = "\x7f"
    else if (event.key === "Tab" && !event.shiftKey) bytes = "\t"
    else if (event.key.length === 1) bytes = event.altKey ? `\x1b${event.key}` : event.key
    if (bytes === null) return
    event.preventDefault()
    event.stopPropagation()
    close()
    term.focus()
    if (bytes) term.input(bytes)
  }

  const close = () => {
    stopGlide()
    waiting = null
    if (!open) return
    const { element } = open
    const focused = element.contains(document.activeElement)
    open = null
    owner = null
    element.remove()
    if (focused) term.focus()
    onReading(false)
  }

  const stopGlide = () => {
    cancelAnimationFrame(glide)
    glide = 0
  }

  term.attachCustomWheelEventHandler((event) => {
    if (!ask || event.ctrlKey || Math.abs(event.deltaX) > Math.abs(event.deltaY)) return !ask
    event.preventDefault()
    stopGlide()
    const { height } = cellSize()
    scrollBy(wheelPixels(event, height, height * term.rows), event.clientX, event.clientY)
    return false
  })

  // The finger that opens the history began on the live screen, and the
  // browser does not hand a gesture over: that first one is moved from here.
  let finger: { id: number; x: number; y: number; startX: number; startY: number; vertical: boolean | null; swipe: Swipe } | null = null
  const inHistory = (event: Event) => (event.target as Element).closest?.(".scrollback") !== null
  const touchStart = (event: TouchEvent) => {
    stopGlide()
    finger = null
    if (event.touches.length !== 1 || inHistory(event)) return
    const { identifier: id, clientX: x, clientY: y } = event.touches[0]
    finger = { id, x, y, startX: x, startY: y, vertical: null, swipe: new Swipe() }
    finger.swipe.move(event.timeStamp, y)
  }
  const touchMove = (event: TouchEvent) => {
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
    scrollBy(moved, finger.x, finger.y)
  }
  const touchEnd = (event: TouchEvent) => {
    const lifted = finger
    finger = null
    if (!lifted?.vertical || event.type === "touchcancel") return
    // No click: it would take the focus, and open the keyboard.
    if (event.cancelable) event.preventDefault()
    let speed = -lifted.swipe.speed(event.timeStamp)
    let last = performance.now()
    const step = (now: number) => {
      const passed = Math.min(64, now - last)
      last = now
      speed *= 0.998 ** passed
      if (Math.abs(speed) < 0.02) return
      scrollBy(speed * passed, lifted.x, lifted.y)
      glide = requestAnimationFrame(step)
    }
    if (Math.abs(speed) > 0.1) glide = requestAnimationFrame(step)
  }
  host.classList.add("scrolls-back")
  host.addEventListener("touchstart", touchStart, { passive: true })
  host.addEventListener("touchmove", touchMove, { passive: false })
  host.addEventListener("touchend", touchEnd, { passive: false })
  host.addEventListener("touchcancel", touchEnd)

  return {
    touched: () => { if (open) open.dirty = true },
    close,
    resized: () => {
      if (!open) return
      // Other columns wrap the rows anew. Other rows (a phone's keyboard) only
      // show more or less of them.
      if (open.cols !== term.cols) return close()
      const height = Math.max(1, open.height + term.rows - open.termRows)
      open.element.style.height = `${height * open.cell.height}px`
    },
    page: (part) => {
      const box = screen().getBoundingClientRect()
      scrollBy(part * box.height, box.left + 1, box.top + 1)
    },
    dispose: () => {
      gone = true
      close()
      host.classList.remove("scrolls-back")
      host.removeEventListener("touchstart", touchStart)
      host.removeEventListener("touchmove", touchMove)
      host.removeEventListener("touchend", touchEnd)
      host.removeEventListener("touchcancel", touchEnd)
    },
  }
}
