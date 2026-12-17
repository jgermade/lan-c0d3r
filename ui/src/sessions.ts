// Display helpers for a machine's tmux sessions.

import type { Machine, TmuxSession } from "./api"

/** A name for a new session that none of `sessions` has. */
export function suggestName(sessions: TmuxSession[]): string {
  const taken = new Set(sessions.map((session) => session.name))
  if (!taken.has("main")) return "main"
  for (let n = 2; ; n++) {
    if (!taken.has(`main-${n}`)) return `main-${n}`
  }
}

export function sessionInfo(session: TmuxSession): string {
  const windows = session.windows === 1 ? "1 window" : `${session.windows} windows`
  const attached =
    session.attached === 0
      ? "not attached"
      : session.attached === 1
        ? "attached once"
        : `attached ${session.attached} times`
  return `${windows} · ${attached}`
}

/** Why the machine's sessions cannot be opened, or `null`. */
export function sessionsBlocker(machine: Machine): string | null {
  if (machine.ssh.state !== "ready") return "set up SSH first"
  const capabilities = machine.ssh.capabilities
  if (!capabilities) return "test the connection first, so lan-coders finds tmux"
  if (!capabilities.tools.tmux) return "tmux was not found on it: install it, then test again"
  return null
}
