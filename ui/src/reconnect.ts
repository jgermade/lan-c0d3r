import type { Api, ConnectionIssue } from "./api"

export const RETRY_INTERVAL_MS = 3_000

/** A single bounded health probe at a time, never an automatic write retry. */
export function watchRecovery(
  api: Pick<Api, "onConnectionChange" | "connectionLost" | "health">,
  onState: (connected: boolean, issue: ConnectionIssue | null) => void,
  page: EventTarget = window,
  visibility: Pick<Document, "hidden" | "addEventListener" | "removeEventListener"> = document,
): () => void {
  let timer: ReturnType<typeof setTimeout> | undefined
  let probing = false
  let disposed = false
  const clear = () => {
    if (timer !== undefined) clearTimeout(timer)
    timer = undefined
  }
  const schedule = (delay: number) => {
    clear()
    if (disposed || probing || !api.connectionLost()) return
    timer = setTimeout(() => { void probe() }, delay)
  }
  const probe = async () => {
    timer = undefined
    if (disposed || probing || !api.connectionLost()) return
    probing = true
    try {
      await api.health()
    } catch {
      // A timed-out request or access redirect is not a recovery.
    } finally {
      probing = false
      schedule(RETRY_INTERVAL_MS)
    }
  }
  const unsubscribe = api.onConnectionChange((connected, issue) => {
    onState(connected, issue)
    if (connected) clear()
    else schedule(RETRY_INTERVAL_MS)
  })
  // Timers are throttled when the tab is hidden or the machine sleeps.
  // Check immediately when the user returns or network access comes back.
  const resume = () => schedule(0)
  const visible = () => { if (!visibility.hidden) resume() }
  page.addEventListener("online", resume)
  page.addEventListener("focus", resume)
  page.addEventListener("pageshow", resume)
  visibility.addEventListener("visibilitychange", visible)
  if (api.connectionLost()) schedule(0)
  return () => {
    disposed = true
    clear()
    unsubscribe()
    page.removeEventListener("online", resume)
    page.removeEventListener("focus", resume)
    page.removeEventListener("pageshow", resume)
    visibility.removeEventListener("visibilitychange", visible)
  }
}
