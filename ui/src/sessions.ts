// Display helpers for a machine's tmux sessions.

import type { Awake, Machine, Profile, TmuxSession } from "./api"

/** A name for a new session, starting with `base`, that none of `sessions` has. */
export function suggestName(sessions: TmuxSession[], base = "main"): string {
  const taken = new Set(sessions.map((session) => session.name))
  if (!taken.has(base)) return base
  for (let n = 2; ; n++) {
    if (!taken.has(`${base}-${n}`)) return `${base}-${n}`
  }
}

/** What runs in the session: its profile's name, or the shell. */
export function runsLabel(session: TmuxSession, profiles: Profile[]): string {
  if (session.profile === null) return "shell"
  return profiles.find((profile) => profile.id === session.profile)?.name ?? "a deleted profile"
}

/** An agent session's state, or null for a shell (whose session ends with it). */
export function agentState(session: TmuxSession): { label: string; exited: boolean } | null {
  if (session.profile === null) return null
  if (session.running) return { label: `running${awakeLabel(session.keep_awake)}`, exited: false }
  const status = session.exit_status === null ? "" : ` (status ${session.exit_status})`
  return { label: `exited${status}`, exited: true }
}

function awakeLabel(awake: Awake | null): string {
  if (awake === "full") return ", keeping the machine awake"
  if (awake === "idle") return ", holding off idle sleep"
  return ""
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
