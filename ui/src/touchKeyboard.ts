// Room for a terminal above a phone's on-screen keyboard. Browsers lay that
// keyboard over the page and only shrink the visual viewport, which would hide
// the prompt: while a terminal has the focus, the page (`.shell` in App.html)
// takes the visible part instead.

/** Browser bars come and go too, but no keyboard is this short. */
export const MIN_KEYBOARD = 120

export interface VisibleArea {
  height: number
  offsetTop: number
  scale: number
}

/** Zooming in shrinks the visible area as well: that is not a keyboard. */
export function keyboardOpen(pageHeight: number, visible: VisibleArea): boolean {
  return Math.abs(visible.scale - 1) < 0.01 && pageHeight - visible.height >= MIN_KEYBOARD
}

/** Calls `onChange` as the keyboard opens and closes for `host`. */
export function followKeyboard(host: HTMLElement, onChange: (open: boolean) => void): () => void {
  const visible = window.visualViewport
  if (!visible) return () => undefined
  const root = document.documentElement
  let open = false
  const update = (focused: boolean) => {
    const next = focused && keyboardOpen(root.clientHeight, visible)
    // Only the terminal that made room gives it back: others are mounted too.
    if (next) {
      root.style.setProperty("--visible-height", `${visible.height}px`)
      root.style.setProperty("--visible-top", `${visible.offsetTop}px`)
    } else if (open) {
      root.style.removeProperty("--visible-height")
      root.style.removeProperty("--visible-top")
    }
    if (next === open) return
    open = next
    onChange(open)
  }
  const moved = () => update(host.contains(document.activeElement))
  const focused = () => update(true)
  const blurred = () => update(false)
  visible.addEventListener("resize", moved)
  visible.addEventListener("scroll", moved)
  host.addEventListener("focusin", focused)
  host.addEventListener("focusout", blurred)
  return () => {
    visible.removeEventListener("resize", moved)
    visible.removeEventListener("scroll", moved)
    host.removeEventListener("focusin", focused)
    host.removeEventListener("focusout", blurred)
    update(false)
  }
}
