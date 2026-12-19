import { MACHINES, tabKey, type Tab } from "./tabs"
import type { TmuxSession } from "./api"

/** Machine first, then the server's session order, then any open tabs not yet listed. */
export function shelf(machine: number, sessions: Pick<TmuxSession, "name">[], tabs: Tab[]) {
  const books = new Map<string, Tab>()
  books.set(MACHINES, { key: MACHINES, machine, session: "" })
  for (const { name } of sessions) {
    const key = tabKey(machine, name)
    books.set(key, { key, machine, session: name })
  }
  for (const tab of tabs) {
    if (tab.machine === machine) books.set(tab.key, tab)
  }
  return [...books.values()]
}

/** Reserve the width of every closed spine before allowing another open book. */
export function capacity(width: number, count: number) {
  const gap = 8
  const spine = 40
  const minPanel = 620
  const space = width - count * (spine + gap) + gap
  return Math.max(1, Math.min(count, Math.floor(space / (minPanel - spine))))
}
