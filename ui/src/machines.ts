// What the machine pages show and send, kept out of the components so it
// can be tested without a DOM.

import type { Machine, MachineInput, MachineStatus, PowerMethod } from "./api"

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
    ...changes,
  }
}

export type Tone = "ok" | "warn" | "off" | "busy" | "muted"

export interface StatusView {
  label: string
  tone: Tone
}

export function statusView(status: MachineStatus): StatusView {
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

/** One line about the last probe: what answered, or what went wrong. */
export function statusDetail(status: MachineStatus, nowSeconds: number): string {
  if (status.checked_at === null) return ""
  const parts: string[] = []
  if (status.state === "online") {
    if (status.ssh_banner) parts.push(status.ssh_banner)
    if (status.latency_ms !== null) parts.push(`${status.latency_ms} ms`)
  } else if (status.detail) {
    parts.push(status.detail)
  }
  parts.push(`checked ${ago(status.checked_at, nowSeconds)}`)
  return parts.join(" · ")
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
