// Display helpers for a machine's tmux sessions.

import { agentOrder, toolGroups } from "./machines"
import type { Capabilities, Awake, Machine, Profile, TmuxSession } from "./api"

/** A name for a new session, starting with `base`, that none of `sessions` has. */
export function suggestName(sessions: TmuxSession[], base = "main"): string {
  const taken = new Set(sessions.map((session) => session.name))
  if (!taken.has(base)) return base
  for (let n = 2; ; n++) {
    if (!taken.has(`${base}-${n}`)) return `${base}-${n}`
  }
}

/** Machine account queries cannot reflect a profile's custom account settings. */
export function quotaAgent(session: TmuxSession | null, profiles: Profile[]): "agy" | "codex" | "claude" | null {
  if (!session?.running || session.profile === null) return null
  const profile = profiles.find((item) => item.id === session.profile)
  if (profile?.program.split("/").pop() === "claude" && session.claude_usage?.agent === "claude") return "claude"
  if (!profile || Object.keys(profile.env).length || profile.program !== profile.builtin) return null
  if (profile.program === "codex" && !profile.args.length) return "codex"
  if (profile.program === "agy" && profile.args.every((arg) => arg === "--remote-control")) return "agy"
  return null
}

/** What runs in the session: its profile's name, or the shell. */
export function runsLabel(session: TmuxSession, profiles: Profile[]): string {
  if (session.profile === null) return "shell"
  return profiles.find((profile) => profile.id === session.profile)?.name ?? "a deleted profile"
}

/** An agent session's Remote Control toggle state, or null when unsupported. */
export function remoteControlState(session: TmuxSession, profiles: Profile[]): { enabled: boolean } | null {
  if (session.profile === null) return null
  const profile = profiles.find((item) => item.id === session.profile)
  if (!profile) return null
  const program = profile.program.split("/").pop() ?? ""
  const supported =
    profile.builtin === "claude" || profile.builtin === "agy" || program === "claude" || program === "agy"
  if (!supported) return null
  if (session.remote_control !== null) return { enabled: session.remote_control }
  return {
    enabled: profile.args.some((arg) => arg === "--remote-control" || arg.startsWith("--remote-control=")),
  }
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
  if (!capabilities) return "test the connection first, so lan-c0d3r finds tmux"
  if (!capabilities.tools.tmux) return "tmux was not found on it: install it, then test again"
  return null
}

const prefixes: Record<string, string> = { shell: "sh-", agy: "ag-", claude: "cc-", codex: "cx-", opencode: "oc-" }

function runnerFor(profile?: Profile | null) {
  const program = profile?.builtin || profile?.program.split("/").pop()
  return agentOrder.find(name => name === program) ?? "shell"
}

export function inRunnerOrder(sessions: TmuxSession[], profiles: Profile[]) {
  const byId = new Map(profiles.map(profile => [profile.id, profile]))
  const groups = { shell: [], agy: [], claude: [], codex: [], opencode: [] } as Record<string, TmuxSession[]>
  for (const session of sessions) {
    const profile = session.profile === null ? null : byId.get(session.profile)
    groups[runnerFor(profile)].push(session)
  }
  return ["shell", ...agentOrder].flatMap(name => groups[name])
}

/** Profiles determine the runner. Session names are arbitrary and only affect display. */
export function sessionCards(cap: Capabilities, sessions: TmuxSession[], profiles: Profile[]) {
  const runners = toolGroups(cap)[0].tools
  const byId = new Map(profiles.map(profile => [profile.id, profile]))
  const names = new Set(sessions.map(session => session.name))
  const rows = sessions.map(session => {
    const profile = session.profile === null ? null : byId.get(session.profile)
    const runner = runnerFor(profile)
    const prefix = prefixes[runner]
    const short = session.name.startsWith(prefix) ? session.name.slice(prefix.length) : ""
    const label = short && !names.has(short) ? short : session.name
    const custom = session.profile !== null && !profile?.builtin ? runsLabel(session, profiles) : ""
    return { session, runner, label, custom, remote: remoteControlState(session, profiles), state: agentState(session) }
  })
  return runners.map(tool => ({
    ...tool,
    profile: profiles.find(profile => profile.builtin === tool.name) ?? null,
    rows: rows.filter(row => row.runner === tool.name),
  }))
}

// Keep the original agent cards, but reserve the Shell runner for the heading.
// Custom/deleted agent profiles never leak into the Shell toolbar.
export function sessionLayout(cap: Capabilities, sessions: TmuxSession[], profiles: Profile[]) {
  const cards = sessionCards(cap, sessions, profiles)
  const shell = cards.find(card => card.name === "shell")!
  const other = shell.rows.filter(row => row.session.profile !== null)
  return {
    shell: { ...shell, rows: shell.rows.filter(row => row.session.profile === null) },
    agents: [
      ...cards.filter(card => card.name !== "shell"),
      ...(other.length ? [{ ...shell, name: "custom", label: "Other", title: "Other agent profiles", detail: "", profile: null, found: true, rows: other }] : []),
    ],
  }
}

export const VISIBLE_AGENT_SLOTS = 3

/** Blank slots keep the cards aligned; additional real sessions scroll, never vanish. */
export function emptyAgentSlots(count: number) {
  return Array.from({ length: Math.max(0, VISIBLE_AGENT_SLOTS - count) }, (_, index) => index)
}
