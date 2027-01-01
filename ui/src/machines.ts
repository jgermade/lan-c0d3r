// What the machine pages show and send, kept out of the components so it
// can be tested without a DOM.

import type {
  Capabilities,
  InstallState,
  Machine,
  MachineInput,
  MachineStatus,
  PowerMethod,
  SshSummary,
  ToolName,
} from "./api"

export const MACHINE_COLORS = [
  "#6366f1",
  "#0ea5e9",
  "#10b981",
  "#f59e0b",
  "#f97316",
  "#ef4444",
  "#ec4899",
  "#8b5cf6",
] as const

/** The machine's chosen accent color, or a stable palette color based on its id. */
export function machineColor(machine: Pick<Machine, "id" | "color"> | null | undefined): string {
  if (!machine) return MACHINE_COLORS[0]
  if (machine.color) return machine.color
  return MACHINE_COLORS[Math.abs(machine.id - 1) % MACHINE_COLORS.length]
}

/** The form's fields, as the inputs hold them: all text. */
export interface MachineForm {
  name: string
  host: string
  ssh_user: string
  ssh_port: string
  mac: string
  power_method: PowerMethod
  wol_target: string
  wol_port: string
  color: string
}

export interface FieldError {
  field: keyof MachineForm
  message: string
}

export function emptyForm(): MachineForm {
  return {
    name: "",
    host: "",
    ssh_user: "",
    ssh_port: "22",
    mac: "",
    power_method: "wol",
    wol_target: "",
    wol_port: "",
    color: "",
  }
}

export function formFromMachine(machine: Machine): MachineForm {
  return {
    name: machine.name,
    host: machine.host,
    ssh_user: machine.ssh_user,
    ssh_port: String(machine.ssh_port),
    mac: machine.mac ?? "",
    power_method: machine.power_method,
    wol_target: machine.wol_target ?? "",
    wol_port: machine.wol_port === null ? "" : String(machine.wol_port),
    color: machine.color ?? "",
  }
}

/** A port field: empty is "not set"; anything but 1 to 65535 is an error. */
function port(form: MachineForm, name: "ssh_port" | "wol_port"): number | null | FieldError {
  const text = form[name].trim()
  if (text === "") return null
  const value = /^\d{1,5}$/.test(text) ? Number(text) : NaN
  if (!(value >= 1 && value <= 65535)) {
    return { field: name, message: "use a port from 1 to 65535" }
  }
  return value
}

const isError = (value: unknown): value is FieldError =>
  typeof value === "object" && value !== null && "field" in value

/**
 * The API input for a form. Only what the browser can tell for sure is
 * checked here (ports are numbers); the server validates the rest and names
 * the field at fault.
 */
export function inputFromForm(form: MachineForm): { input: MachineInput } | { error: FieldError } {
  const sshPort = port(form, "ssh_port")
  if (isError(sshPort)) return { error: sshPort }
  const wolPort = port(form, "wol_port")
  if (isError(wolPort)) return { error: wolPort }
  const optional = (text: string) => (text.trim() === "" ? null : text.trim())
  const input: MachineInput = {
    name: form.name.trim(),
    host: form.host.trim(),
    ssh_user: form.ssh_user.trim(),
    mac: optional(form.mac),
    power_method: form.power_method,
    wol_target: optional(form.wol_target),
    wol_port: wolPort,
    color: optional(form.color),
  }
  if (sshPort !== null) input.ssh_port = sshPort
  return { input }
}

/** A machine's input with one field changed, for one-click fixes. */
export function inputWith(machine: Machine, changes: Partial<MachineInput>): MachineInput {
  return {
    name: machine.name,
    host: machine.host,
    ssh_user: machine.ssh_user,
    ssh_port: machine.ssh_port,
    mac: machine.mac,
    power_method: machine.power_method,
    wol_target: machine.wol_target,
    wol_port: machine.wol_port,
    color: machine.color,
    ...changes,
  }
}

export type Tone = "ok" | "warn" | "bad" | "off" | "busy" | "muted"

export interface StatusView {
  label: string
  tone: Tone
}

export function statusView(status: MachineStatus, verified = true): StatusView {
  if (!verified) return { label: "unknown", tone: "muted" }
  if (status.waking && status.state !== "online") return { label: "waking…", tone: "busy" }
  switch (status.state) {
    case "online":
      return { label: "online", tone: "ok" }
    case "no_ssh":
      return { label: "no SSH", tone: "warn" }
    case "offline":
      return { label: "offline", tone: "off" }
    case "unresolved":
      return { label: "unknown host", tone: "warn" }
    case "unknown":
      return { label: "not checked", tone: "muted" }
  }
}

/** Keep the changing figures separate so each can occupy a stable slot. */
export function statusParts(status: MachineStatus, nowSeconds: number, verified = true) {
  const parts: { kind: "detail" | "latency" | "age"; text: string }[] = []
  if (!verified) {
    const text = status.checked_at === null ? "Not verified" : `Last checked ${ago(status.checked_at, nowSeconds)}`
    parts.push({ kind: "detail", text })
    return parts
  }
  if (status.checked_at === null) {
    parts.push({ kind: "detail", text: "Awaiting first check…" })
    return parts
  }
  if (status.state === "online") {
    if (status.ssh_banner) parts.push({ kind: "detail", text: status.ssh_banner })
    if (status.latency_ms !== null) parts.push({ kind: "latency", text: `${status.latency_ms} ms` })
  } else if (status.detail) {
    parts.push({ kind: "detail", text: status.detail })
  }
  parts.push({ kind: "age", text: `checked ${ago(status.checked_at, nowSeconds)}` })
  return parts
}

export function ago(thenSeconds: number, nowSeconds: number): string {
  const seconds = Math.max(0, Math.round(nowSeconds - thenSeconds))
  if (seconds < 5) return "just now"
  if (seconds < 60) return `${seconds} s ago`
  if (seconds < 3600) return `${Math.floor(seconds / 60)} min ago`
  if (seconds < 86400) return `${Math.floor(seconds / 3600)} h ago`
  return `${Math.floor(seconds / 86400)} d ago`
}

export type MacHint =
  | { kind: "suggest"; mac: string }
  | { kind: "mismatch"; mac: string }

/**
 * What the gateway's neighbor table says about the machine's MAC address: a
 * suggestion when none is registered, a warning when it differs (a typo, a
 * second network card, or a sleep proxy answering for a sleeping Mac).
 */
export function macHint(machine: Machine): MacHint | null {
  const seen = machine.status.seen_mac
  if (!seen) return null
  if (machine.mac === null) return { kind: "suggest", mac: seen }
  if (machine.mac.toLowerCase() !== seen.toLowerCase()) return { kind: "mismatch", mac: seen }
  return null
}

/** Why a machine cannot be woken, or null if it can. */
export function wakeBlocker(machine: Machine): string | null {
  if (machine.power_method === "none") return "no power-on method"
  if (machine.mac === null) return "set its MAC address to wake it"
  return null
}

/** `user@host` with the port when it is not 22, IPv6 hosts in brackets. */
export function sshTarget(machine: Machine): string {
  const host = machine.host.includes(":") ? `[${machine.host}]` : machine.host
  const port = machine.ssh_port === 22 ? "" : `:${machine.ssh_port}`
  return `${machine.ssh_user}@${host}${port}`
}

export function sshView(ssh: SshSummary, verified = true): StatusView {
  if (!verified) return { label: "SSH unverified", tone: "muted" }
  switch (ssh.state) {
    case "ready":
      return { label: "SSH ready", tone: "ok" }
    case "needs_key":
      return { label: "key not added", tone: "warn" }
    case "needs_host_key":
      return { label: "SSH not set up", tone: "muted" }
    case "host_key_changed":
      return { label: "host key changed", tone: "bad" }
  }
}

export function installStateView(state: InstallState): StatusView {
  switch (state) {
    case "running":
      return { label: "installing…", tone: "busy" }
    case "succeeded":
      return { label: "installed", tone: "ok" }
    case "failed":
      return { label: "failed", tone: "bad" }
  }
}

/** `macOS 26.1 · arm64`. */
export function platformLabel(capabilities: Capabilities): string {
  const fallback = capabilities.os === "macos" ? "macOS" : capabilities.os === "linux" ? "Linux" : capabilities.os
  const name = capabilities.os_name ?? fallback
  const version = capabilities.os_version ? ` ${capabilities.os_version}` : ""
  return `${name}${version} · ${capabilities.arch}`
}

/** The version number in a tool's version line: `tmux 3.5a` gives `3.5a`. */
export function versionNumber(line: string | null): string {
  const match = line?.match(/\d+(?:\.\d+)+[0-9a-z.+-]*/i)
  return match ? match[0] : ""
}

export interface ToolView {
  name: ToolName
  label: string
  found: boolean
  /** Version, and for Colima whether it runs. */
  detail: string
  /** Where it is, or that it is missing. */
  title: string
}

const TOOL_LABELS: [ToolName, string][] = [
  ["tmux", "tmux"],
  ["colima", "Colima"],
  ["kiri", "Kiri"],
  ["docker", "Docker"],
  ["claude", "Claude"],
  ["agy", "Antigravity"],
  ["codex", "Codex"],
  ["opencode", "OpenCode"],
  ["copilot", "Copilot"],
]

export function toolViews(capabilities: Capabilities): ToolView[] {
  return TOOL_LABELS.map(([name, label]) => {
    const tool = capabilities.tools[name]
    if (!tool) return { name, label, found: false, detail: "", title: `${label} was not found` }
    const parts = [versionNumber(tool.version)]
    if (name === "colima" && capabilities.colima_running !== null) {
      parts.push(capabilities.colima_running ? "running" : "stopped")
    }
    return { name, label, found: true, detail: parts.filter(Boolean).join(", "), title: tool.path }
  })
}

export const agentOrder = ["agy", "claude", "codex", "opencode", "copilot"] as const

/** Keep the same runner order regardless of installation state. */
export function toolGroups(capabilities: Capabilities) {
  const views = toolViews(capabilities)
  const tool = (id: ToolName) => views.find((item) => item.name === id)!
  const shell = { name: "shell", label: "Shell", found: true, detail: "", title: capabilities.shell || "Login shell" }
  return [
    { label: "Session runners", tools: [shell, ...agentOrder.map(tool)] },
    { label: "Environment tools", tools: [tool("tmux"), tool("colima"), tool("docker"), tool("kiri")] },
  ]
}

/** The tools found and missing, by label, for one line on the card. */
export function toolSummary(capabilities: Capabilities): { found: string[]; missing: string[] } {
  const tools = toolViews(capabilities)
  return {
    found: tools.filter((tool) => tool.found).map((tool) => tool.label),
    missing: tools.filter((tool) => !tool.found).map((tool) => tool.label),
  }
}

/**
 * The command that installs tmux by hand: Homebrew's where the machine has
 * it (or is a Mac), else the package manager of the Linux distributions
 * lan-c0d3r recognizes; null for others.
 */
export function tmuxCommand(capabilities: Capabilities): string | null {
  if (capabilities.tools.brew || capabilities.os === "macos") return "brew install tmux"
  if (capabilities.os !== "linux") return null
  const name = (capabilities.os_name ?? "").toLowerCase()
  if (/debian|ubuntu|raspbian|mint|pop!_os|elementary/.test(name)) return "sudo apt install tmux"
  if (/fedora|red hat|centos|rocky|alma/.test(name)) return "sudo dnf install tmux"
  if (/arch|manjaro|endeavour|cachy/.test(name)) return "sudo pacman -S tmux"
  return null
}

/**
 * Whether lan-c0d3r can install tmux on the machine itself: SSH works,
 * tmux is missing, and detection found Homebrew (it never uses sudo).
 */
export function canInstallTmux(machine: Machine): boolean {
  const capabilities = machine.ssh.capabilities
  return machine.ssh.state === "ready" && !!capabilities && !capabilities.tools.tmux && !!capabilities.tools.brew
}

/** Things worth fixing on the machine, from what detection found. */
export function capabilityNotes(capabilities: Capabilities): string[] {
  const notes: string[] = []
  if (capabilities.os !== "windows" && !capabilities.tools.tmux) {
    const how = capabilities.tools.brew
      ? "Install tmux on the machine's card does it with Homebrew"
      : (tmuxCommand(capabilities) ?? "install it with the system's package manager")
    notes.push(`tmux is missing: sessions need it (${how}).`)
  }
  if (capabilities.admin) {
    notes.push(
      `${capabilities.user ?? "This user"} is an administrator: a dedicated user without admin rights ` +
        "limits what an agent can do (see docs/machine-setup.md).",
    )
  }
  if (!capabilities.sleep && capabilities.os === "linux") {
    notes.push("To let lan-c0d3r suspend it, allow `systemctl suspend` in sudoers (see docs/machine-setup.md).")
  }
  return notes
}

/** Why lan-c0d3r cannot put the machine to sleep, or null if it can. */
export function sleepBlocker(machine: Machine): string | null {
  if (machine.ssh.state !== "ready") return "set up SSH first"
  const capabilities = machine.ssh.capabilities
  if (!capabilities) return "test the connection first, so lan-c0d3r knows how"
  if (!capabilities.sleep) {
    return capabilities.os === "linux"
      ? "allow `systemctl suspend` in sudoers, then test again"
      : "lan-c0d3r knows no way to put it to sleep"
  }
  return null
}

/** Whether deleting the machine should offer to remove its line first. */
export function canRemoveLine(machine: Machine): boolean {
  return machine.ssh.state === "ready" && machine.ssh.capabilities?.os !== "windows"
}

/** What to do about an SSH failure, by the server's error code. */
export function sshErrorHint(code: string | null | undefined, machine: Machine): string {
  switch (code) {
    case "key_refused":
      return (
        `Check that the command in step 2 ran on this machine as ${machine.ssh_user}. If it did, the ` +
        "gateway's address may have changed since: reset the key and run the new command."
      )
    case "password_refused":
      return "Check the SSH account password and password authentication on the target, or use manual setup."
    case "unreachable":
      return "The gateway could not reach the SSH port. Check the target SSH server, firewall and network from the gateway, then try again."
    case "timeout":
      return "The gateway did not complete SSH in time. Check the target and try again."
    case "unresolved":
      return "Its address does not resolve: check it with Edit."
    default:
      return ""
  }
}
