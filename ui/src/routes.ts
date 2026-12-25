// The page's address, in the hash: the host, machines (optionally with one
// machine's sessions open), the profiles, devices or tunnel page, or a
// terminal's tab.

import { LOCAL_HOST_ID, SESSION_NAME } from "./api"

export type Route =
  | { page: "host" }
  | { page: "machines"; sessionsFor: number | null }
  | { page: "profiles" }
  | { page: "devices" }
  | { page: "appearance" }
  | { page: "tunnel" }
  | { page: "security" }
  | { page: "updates" }
  | { page: "integrations" }
  | { page: "terminal"; machine: number; session: string }
  | { page: "direct"; machine: number }
  | { page: "screen"; machine: number }

export const PROFILES_HREF = "#/profiles"
export const DEVICES_HREF = "#/devices"
export const SETTINGS_HREF = "#/settings"
export const APPEARANCE_HREF = "#/appearance"
export const TUNNEL_HREF = "#/tunnel"
export const SECURITY_HREF = "#/security"
export const INTEGRATIONS_HREF = "#/integrations"
export const UPDATES_HREF = "#/updates"

const TERMINAL = /^#\/m\/(\d{1,9})\/s\/([^/]+)$/
const SCREEN = /^#\/m\/(\d{1,9})\/screen$/
const MACHINE = /^#\/m\/(\d{1,9})$/

/** Anything it does not know is the machines page. */
export function parseRoute(hash: string): Route {
  if (hash === "" || hash === "#/") return { page: "host" }
  if (hash === "#/host/shell") return { page: "direct", machine: LOCAL_HOST_ID }
  if (hash === "#/machines") return { page: "machines", sessionsFor: null }
  if (hash === PROFILES_HREF) return { page: "profiles" }
  if (hash === DEVICES_HREF) return { page: "devices" }
  // Settings opens on its first section.
  if (hash === SETTINGS_HREF) return { page: "appearance" }
  if (hash === APPEARANCE_HREF) return { page: "appearance" }
  if (hash === TUNNEL_HREF) return { page: "tunnel" }
  if (hash === SECURITY_HREF) return { page: "security" }
  if (hash === INTEGRATIONS_HREF) return { page: "integrations" }
  if (hash === UPDATES_HREF) return { page: "updates" }
  const terminal = TERMINAL.exec(hash)
  if (terminal) {
    let session = ""
    try {
      session = decodeURIComponent(terminal[2])
    } catch {
      session = ""
    }
    if (SESSION_NAME.test(session)) {
      return { page: "terminal", machine: Number(terminal[1]), session }
    }
  }
  const direct = /^#\/m\/(\d{1,9})\/host-shell$/.exec(hash)
  if (direct) return { page: "direct", machine: Number(direct[1]) }
  const screen = SCREEN.exec(hash)
  if (screen) return { page: "screen", machine: Number(screen[1]) }
  const machine = MACHINE.exec(hash)
  return { page: "machines", sessionsFor: machine ? Number(machine[1]) : null }
}

export function terminalHref(machine: number, session: string): string {
  return `#/m/${machine}/s/${encodeURIComponent(session)}`
}

export function directHref(machine: number): string {
  return machine === LOCAL_HOST_ID ? "#/host/shell" : `#/m/${machine}/host-shell`
}

/** The remote screen (noVNC) tab for a machine. */
export function screenHref(machine: number): string {
  return `#/m/${machine}/screen`
}

/** The machines page with this machine's sessions open. */
export function sessionsHref(machine: number): string {
  return `#/m/${machine}`
}
