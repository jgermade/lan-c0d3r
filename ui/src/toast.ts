// Lightweight floating, auto-dismissing toast notifications.
// Uses a `popover="manual"` container so toasts stay in the top layer above
// open native `<dialog>` modals (and falls back cleanly to fixed positioning).

import type { ConnectionIssue } from "./api"

export type ToastTone = "ok" | "error"

export interface ToastOptions {
  tone?: ToastTone
  duration?: number
  key?: string
  persistent?: boolean
  reconnect?: boolean
}

const MAX_TOASTS = 4
let stack: HTMLDivElement | null = null

function ensureStack(): HTMLDivElement {
  if (stack && stack.isConnected) return stack
  const el = document.createElement("div")
  el.className = "lc-toast-stack"
  el.setAttribute("popover", "manual")
  el.setAttribute("aria-live", "polite")
  document.body.append(el)
  if (typeof el.showPopover === "function") {
    try {
      el.showPopover()
    } catch {
      // Already open or unsupported.
    }
  }
  stack = el
  return el
}

function dismissToast(toast: HTMLDivElement): void {
  if (toast.dataset.leaving) return
  toast.dataset.leaving = "1"
  toast.classList.add("leaving")
  let removed = false
  const remove = () => {
    if (removed) return
    removed = true
    toast.remove()
    if (stack && stack.childElementCount === 0 && typeof stack.hidePopover === "function") {
      try {
        stack.hidePopover()
      } catch {
        // Already hidden.
      }
    }
  }
  toast.addEventListener("transitionend", remove, { once: true })
  setTimeout(remove, 260)
}

/** Shows a temporary floating toast notification. */
export function showToast(message: string, { tone = "ok", duration, key, persistent = false, reconnect = false }: ToastOptions = {}): void {
  const text = message.trim()
  if (!text) return
  const host = ensureStack()
  if (typeof host.showPopover === "function" && !host.matches(":popover-open")) {
    try {
      host.showPopover()
    } catch {
      // Ignore.
    }
  }
  if (key) {
    for (const previous of Array.from(host.children)) {
      if ((previous as HTMLElement).dataset.key === key) previous.remove()
    }
  }
  while (host.childElementCount >= MAX_TOASTS) {
    const oldest = host.querySelector<HTMLDivElement>(".lc-toast:not([data-persistent])")
    if (!oldest) break
    oldest.remove()
  }

  const toast = document.createElement("div")
  toast.className = tone === "error" ? "lc-toast error" : "lc-toast"
  if (key) toast.dataset.key = key
  if (persistent) toast.dataset.persistent = "1"
  toast.setAttribute("role", tone === "error" ? "alert" : "status")

  const dot = document.createElement("span")
  dot.className = "lc-toast-dot"
  dot.setAttribute("aria-hidden", "true")

  const body = document.createElement("span")
  body.className = "lc-toast-text"
  body.textContent = text

  const close = document.createElement("button")
  close.type = "button"
  close.className = "lc-toast-close"
  close.setAttribute("aria-label", "Dismiss notification")
  close.textContent = "×"
  close.addEventListener("click", () => dismissToast(toast))

  toast.append(dot, body)
  if (reconnect) {
    // Reauthorize in a separate top-level tab. Existing session tabs stay
    // intact; the original page keeps probing and shares any renewed cookie.
    const action = document.createElement("a")
    action.href = "/"
    action.target = "_blank"
    action.rel = "noopener noreferrer"
    action.className = "lc-toast-action"
    action.textContent = "Reconnect"
    action.title = "Open the gateway to restore access without reloading this tab."
    toast.append(action)
  }
  if (!persistent) toast.append(close)
  host.append(toast)
  if (persistent) return

  const delay = duration ?? (tone === "error" ? 6000 : 4000)
  let remaining = delay
  let startedAt = Date.now()
  let timer: ReturnType<typeof setTimeout> | undefined

  const schedule = () => {
    startedAt = Date.now()
    if (toast.isConnected) timer = setTimeout(() => dismissToast(toast), remaining)
  }
  const pause = () => {
    if (timer !== undefined) {
      clearTimeout(timer)
      timer = undefined
      remaining = Math.max(800, remaining - (Date.now() - startedAt))
    }
  }
  toast.addEventListener("pointerenter", pause)
  toast.addEventListener("pointerleave", schedule)
  toast.addEventListener("focusin", pause)
  toast.addEventListener("focusout", schedule)
  schedule()
}

/** One shared notification across all pages; recovery replaces the outage. */
export function showConnectionToast(connected: boolean, issue: ConnectionIssue | null = null): void {
  const access = !connected && issue === "access"
  showToast(connected ? "Connection restored" : access ? "Gateway access needs to be restored." : "Connection lost. Reconnecting…", {
    key: "gateway-connection",
    tone: connected ? "ok" : "error",
    persistent: !connected,
    reconnect: access,
    duration: 4000,
  })
}
