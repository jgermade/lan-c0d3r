import { MACHINES, tabKey, type Tab } from "./tabs"
import type { TmuxSession } from "./api"

export function edgeSpines() {
  try {
    return localStorage.getItem("lan-c0d3r.spines") === "edges"
  } catch {
    return false
  }
}

/** Split intervening spines between the edges without moving them on focus changes. */
export function leftOfPanels(books: Tab[], visible: Set<string>, key: string) {
  const first = books.findIndex((book) => visible.has(book.key))
  let last = books.length - 1
  while (last > first && !visible.has(books[last].key)) last--
  return books.findIndex((book) => book.key === key) < (first + last) / 2
}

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

/** The machine already has its own button. Mirror the remaining books in visual order. */
export function shelfTabs(books: Tab[], visible: Set<string>, edges: boolean) {
  const tabs = books.filter(tab => tab.key !== MACHINES)
  if (!edges || visible.size < 2) return tabs
  const left: Tab[] = [], front: Tab[] = [], right: Tab[] = []
  for (const tab of tabs) {
    if (visible.has(tab.key)) front.push(tab)
    else if (leftOfPanels(books, visible, tab.key)) left.push(tab)
    else right.push(tab)
  }
  return [...left, ...front, ...right]
}

/** Reserve the width of every closed spine before allowing another open book. */
export function capacity(width: number, count: number) {
  const gap = 8
  const spine = 40
  const minPanel = 620
  const space = width - count * (spine + gap) + gap
  return Math.max(1, Math.min(count, Math.floor(space / (minPanel - spine))))
}
