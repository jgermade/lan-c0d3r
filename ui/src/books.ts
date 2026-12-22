import { HOST, MACHINES, tabKey, type StorageLike, type Tab } from "./tabs"
import { LOCAL_HOST_ID, type TmuxSession } from "./api"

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

type Dismissed = Record<string, number | null>
const DISMISSED = "lan-c0d3r.dismissed"

export function loadDismissed(storage: StorageLike | null): Dismissed {
  try {
    const value = JSON.parse(storage?.getItem(DISMISSED) ?? "{}")
    if (value && typeof value === "object" && !Array.isArray(value)) return value
  } catch {
    // Storage can be unavailable or corrupt.
  }
  return {}
}

export function saveDismissed(storage: StorageLike | null, dismissed: Dismissed) {
  try {
    storage?.setItem(DISMISSED, JSON.stringify(dismissed))
  } catch {
    // Still hide closed sessions until reload.
  }
}

/** Keep the full machine inventory intact. A replacement session with the same name is a new book. */
export function shelf(
  machine: number, sessions: (Pick<TmuxSession, "name"> & { created_at?: number })[], tabs: Tab[],
  { gateway = false, dismissed = {} }: { gateway?: boolean, dismissed?: Dismissed } = {},
) {
  const books = new Map<string, Tab>()
  if (gateway) books.set(HOST, { key: HOST, machine, session: "" })
  if (machine !== LOCAL_HOST_ID) books.set(MACHINES, { key: MACHINES, machine, session: "" })
  for (const { name, created_at } of sessions) {
    const key = tabKey(machine, name)
    if (key in dismissed && (dismissed[key] === null || dismissed[key] === created_at)) continue
    books.set(key, { key, machine, session: name })
  }
  for (const tab of tabs) {
    if (tab.machine === machine) books.set(tab.key, tab)
  }
  return [...books.values()]
}

/** The logo and machine button already link to their pages. Mirror the remaining books in visual order. */
export function shelfTabs(books: Tab[], visible: Set<string>, edges: boolean) {
  const tabs = books.filter(tab => tab.key !== MACHINES && tab.key !== HOST)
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
