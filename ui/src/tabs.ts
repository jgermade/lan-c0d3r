// Open terminals as tabs. A tab's terminal stays connected while another tab
// is in front; the list survives a reload (sessionStorage: one list per
// browser tab).

import { SESSION_NAME } from "./api"
import type { Route } from "./routes"
import type { TerminalState } from "./terminal"

export interface Tab {
  /** `<machine>/<session>` for terminals, or `screen:<machine>` for remote screens. */
  key: string
  /** Omitted for terminals (backwards-compatible with stored tabs). */
  kind?: "screen" | "direct"
  machine: number
  session: string
}

/** The machines page, or a tab's key. */
export type Active = string

export const HOST: Active = "host"
export const MACHINES: Active = "machines"
export const PROFILES: Active = "profiles"
export const DEVICES: Active = "devices"
export const APPEARANCE: Active = "appearance"
export const TUNNEL: Active = "tunnel"
export const SECURITY: Active = "security"
export const INTEGRATIONS: Active = "integrations"
export const UPDATES: Active = "updates"

/** A page (machines, profiles, devices, settings or tunnel), not a terminal, is in front. */
export function isPage(active: Active): boolean {
  return active === HOST || active === MACHINES || active === PROFILES || active === DEVICES || active === APPEARANCE || active === TUNNEL || active === SECURITY || active === UPDATES || active === INTEGRATIONS
}
const STORAGE_KEY = "lan-c0d3r.tabs"

export function tabKey(machine: number, session: string): string {
  return `${machine}/${session}`
}

export function screenTabKey(machine: number): string {
  return `screen:${machine}`
}

/** The tabs, and the one in front, after going to `route`. */
export function follow(tabs: Tab[], route: Route): { tabs: Tab[]; active: Active } {
  if (route.page === "host") return { tabs, active: HOST }
  if (route.page === "machines") return { tabs, active: MACHINES }
  if (route.page === "profiles") return { tabs, active: PROFILES }
  if (route.page === "devices") return { tabs, active: DEVICES }
  if (route.page === "appearance") return { tabs, active: APPEARANCE }
  if (route.page === "tunnel") return { tabs, active: TUNNEL }
  if (route.page === "security") return { tabs, active: SECURITY }
  if (route.page === "integrations") return { tabs, active: INTEGRATIONS }
  if (route.page === "updates") return { tabs, active: UPDATES }
  if (route.page === "direct") {
    const key = "direct:" + route.machine
    if (tabs.some(tab => tab.key === key)) return { tabs, active: key }
    return { tabs: [...tabs, { key, kind: "direct", machine: route.machine, session: "Shell" }], active: key }
  }
  if (route.page === "screen") {
    const key = screenTabKey(route.machine)
    if (tabs.some((tab) => tab.key === key)) return { tabs, active: key }
    return { tabs: [...tabs, { key, kind: "screen", machine: route.machine, session: "screen" }], active: key }
  }
  const key = tabKey(route.machine, route.session)
  if (tabs.some((tab) => tab.key === key)) return { tabs, active: key }
  return { tabs: [...tabs, { key, machine: route.machine, session: route.session }], active: key }
}

/**
 * Closes a tab. Prefer an already visible neighbor, then the same machine's
 * next tab to the right, else its nearest to the left. After a machine's last
 * tab, its details (the machines page), never another machine's session.
 */
export function close(tabs: Tab[], key: string, active: Active, alongside: string[] = []): { tabs: Tab[]; active: Active } {
  const index = tabs.findIndex((tab) => tab.key === key)
  if (index < 0) return { tabs, active }
  const rest = tabs.filter((tab) => tab.key !== key)
  if (active !== key) return { tabs: rest, active }
  const visible = alongside.find(other => other === HOST || other === MACHINES || rest.some(tab => tab.key === other))
  if (visible) return { tabs: rest, active: visible }
  const { machine } = tabs[index]
  const next = rest.slice(index).find(tab => tab.machine === machine)
    ?? rest.slice(0, index).filter(tab => tab.machine === machine).at(-1)
  return { tabs: rest, active: next ? next.key : MACHINES }
}

/**
 * The tabs of each machine together, for the phone's sessions menu: machines in
 * the order given, then any others. Machines without tabs are left out.
 */
export function groupTabs(tabs: Tab[], order: number[]): { machine: number; tabs: Tab[] }[] {
  const groups = new Map<number, Tab[]>(order.map((machine) => [machine, []]))
  for (const tab of tabs) {
    const group = groups.get(tab.machine)
    if (group) group.push(tab)
    else groups.set(tab.machine, [tab])
  }
  return [...groups].filter(([, own]) => own.length > 0).map(([machine, own]) => ({ machine, tabs: own }))
}

/** The dot on a tab. */
export type Tone = "open" | "busy" | "idle" | "bad"

/** `undefined`: the terminal has not been shown since the page loaded. */
export function toneOf(state: TerminalState | undefined): Tone {
  switch (state?.kind) {
    case "open":
      return "open"
    case "connecting":
    case "waiting":
      return "busy"
    case "ended":
    case "failed":
      return "bad"
    default:
      return "idle"
  }
}

const TONE_TEXT: Record<Tone, string> = {
  open: "attached",
  busy: "connecting",
  idle: "not attached",
  bad: "ended or failed",
}

/** What a tab says when hovered: `work on mac-mini · attached`. */
export function tabTitle(tab: Tab, machineName: string, tone: Tone): string {
  const where = machineName ? ` on ${machineName}` : ""
  return `${tab.session}${where} · ${TONE_TEXT[tone]}`
}

export interface StorageLike {
  getItem(key: string): string | null
  setItem(key: string, value: string): void
}

/** The page's sessionStorage; `null` where the browser refuses it. */
export function pageStorage(): StorageLike | null {
  try {
    return window.sessionStorage
  } catch {
    return null
  }
}

/** The tabs kept for this browser tab; anything odd in there is dropped. */
export function loadTabs(storage: StorageLike | null): Tab[] {
  let value: unknown
  try {
    value = JSON.parse(storage?.getItem(STORAGE_KEY) ?? "[]")
  } catch {
    return []
  }
  if (!Array.isArray(value)) return []
  const tabs: Tab[] = []
  for (const item of value) {
    if (typeof item !== "object" || item === null) continue
    const { machine, session, kind } = item as Record<string, unknown>
    if (typeof machine !== "number" || !Number.isSafeInteger(machine) || machine < 1) continue
    if (kind === "screen") {
      const key = screenTabKey(machine)
      if (!tabs.some((tab) => tab.key === key)) tabs.push({ key, kind: "screen", machine, session: "screen" })
      continue
    }
    if (typeof session !== "string" || !SESSION_NAME.test(session)) continue
    const key = tabKey(machine, session)
    if (!tabs.some((tab) => tab.key === key)) tabs.push({ key, machine, session })
  }
  return tabs
}

export function saveTabs(storage: StorageLike | null, tabs: Tab[]): void {
  try {
    storage?.setItem(
      STORAGE_KEY,
      JSON.stringify(
        tabs.filter(tab => tab.kind !== "direct").map(({ kind, machine, session }) =>
          kind === "screen" ? { kind: "screen", machine } : { machine, session },
        ),
      ),
    )
  } catch {
    // Storage full or refused: the tabs just won't come back after a reload.
  }
}
