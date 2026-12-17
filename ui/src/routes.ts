// The page's address, in the hash: the machines page (optionally with one
// machine's sessions open), or a full-page terminal.

import { SESSION_NAME } from "./api"

export type Route =
  | { page: "machines"; sessionsFor: number | null }
  | { page: "terminal"; machine: number; session: string }

const TERMINAL = /^#\/m\/(\d{1,9})\/s\/([^/]+)$/
const MACHINE = /^#\/m\/(\d{1,9})$/

/** Anything it does not know is the machines page. */
export function parseRoute(hash: string): Route {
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
  const machine = MACHINE.exec(hash)
  return { page: "machines", sessionsFor: machine ? Number(machine[1]) : null }
}

export function terminalHref(machine: number, session: string): string {
  return `#/m/${machine}/s/${encodeURIComponent(session)}`
}

/** The machines page with this machine's sessions open. */
export function sessionsHref(machine: number): string {
  return `#/m/${machine}`
}
