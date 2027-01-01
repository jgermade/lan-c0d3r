import { intergateRenewURL, renewIntergateAccess, RENEW_FAILURE_COOLDOWN_MS } from "./intergateRenew"
// Client for the lan-c0d3r HTTP API. Responses are checked, not trusted:
// a shape the UI does not expect fails loudly here instead of rendering
// half a page.

import {
  type AuthState,
  type Device,
  type DeviceList,
  type TotpEnrollment,
  parseAuthState,
  parseDevice,
  parseDeviceList,
  parseEnrollment as parseTotpEnrollment,
} from "./auth"
import {
  type GateInfo,
  type ScannedHostKey,
  type TunnelCheck,
  type TunnelInput,
  type TunnelView,
  type TunnelAccess,
  type TunnelPasskey,
  type TunnelPasskeys,
  parseCheck,
  parseGateInfo,
  parseScan,
  parseTunnelView,
  parseTunnelPasskey,
  parseTunnelPasskeys,
} from "./tunnel"

export interface Health {
  status: string
  version: string
}

export type Reachability = "unknown" | "online" | "no_ssh" | "offline" | "unresolved"
export type PowerMethod = "wol" | "none"

export interface MachineStatus {
  state: Reachability
  checked_at: number | null
  latency_ms: number | null
  address: string | null
  ssh_banner: string | null
  detail: string | null
  seen_mac: string | null
  waking: boolean
}

export type SshState = "needs_host_key" | "host_key_changed" | "needs_key" | "ready"
export type InstallState = "running" | "succeeded" | "failed"

export interface TmuxInstall {
  state: InstallState
  command: string
  log: string
  truncated: boolean
  error: string | null
  started_at: number
  finished_at: number | null
}

export interface Tool {
  path: string
  version: string | null
}

export const TOOL_NAMES = ["tmux", "colima", "kiri", "docker", "claude", "agy", "codex", "opencode", "copilot", "brew"] as const
export type ToolName = (typeof TOOL_NAMES)[number]

export type SleepCommand =
  | { method: "pmset"; pmset: string }
  | { method: "sudo_systemctl"; sudo: string; systemctl: string }

/** `sleep_and_idle`: the machine stays up; `idle`: only idle sleep is held off. */
export type InhibitWhat = "sleep_and_idle" | "idle"

/** What keeps the machine awake while an agent runs. */
export type KeepAwake =
  | { method: "caffeinate"; caffeinate: string }
  | { method: "systemd_inhibit"; inhibit: string; what: InhibitWhat }

/** Remote desktop (VNC / RDP) listeners observed during detection. */
export interface ScreenInfo {
  vnc_5900: boolean
  vnc_5900_ipv6: boolean
  vnc_other_ports: number[]
  rdp_3389: boolean
  session_type: string | null
}

/** What detection found on a machine. */
export interface Capabilities {
  windows_helper?: boolean
  windows_managed_helper?: boolean
  windows_opencode_helper?: boolean
  windows_copilot_helper?: boolean
  detected_at: number
  os: string
  os_name: string | null
  os_version: string | null
  kernel: string | null
  arch: string
  hostname: string | null
  user: string | null
  admin: boolean
  shell: string | null
  console_user: string | null
  tools: Record<ToolName, Tool | null>
  colima_running: boolean | null
  docker_context: string | null
  docker_contexts: string[]
  sleep: SleepCommand | null
  /** The UTF-8 locale sessions get as `LANG`. */
  locale: string | null
  keep_awake: KeepAwake | null
  /** Remote desktop listeners found during detection; null if not checked yet. */
  screen: ScreenInfo | null
}

export interface SshSummary {
  state: SshState
  key_verified_at: number | null
  capabilities: Capabilities | null
  tmux_install: InstallState | null
}

/** Fingerprints of the machine's host key: the pinned one, and the one it showed. */
export interface HostKeyInfo {
  pinned: string | null
  pinned_at: number | null
  offered: string | null
  offered_at: number | null
}

/** Everything needed to set up a machine's SSH access. */
export interface Enrollment extends SshSummary {
  public_key: string
  key_fingerprint: string
  key_created_at: number
  line: string | null
  install_command: string | null
  gateway_address: string | null
  gateway_address_error: string | null
  host_key: HostKeyInfo
  fingerprint_command: string
}

export interface Rotation {
  removed_lines: number
  warning: string | null
}

export interface ScreenSetupScript {
  path: string
  run_command: string
  script: string
}

export type CiRunnerState = "disabled" | "starting" | "idle" | "running_job" | "draining" | "unknown" | "failed"
export type CiRunnerMode = "container" | "native"
export type CiRunnerProvider = "github" | "gitlab" | "gitea" | "forgejo"
export type CiRunnerScope = { kind: "forgejo_repository"; instance: string; owner: string; repository: string } | { kind: "gitea_repository"; instance: string; owner: string; repository: string } | { kind: "gitlab_project"; project_id: number } | { kind: "repository"; owner: string; repository: string } | { kind: "organization"; owner: string; runner_group_id: number }
export interface CiRunnerView {
  state: CiRunnerState
  enabled: boolean
  mode: CiRunnerMode | null
  provider?: CiRunnerProvider | null
  name: string | null
  message: string | null
}
export interface CiRunnerRequest {
  config: { scope: CiRunnerScope; mode: CiRunnerMode; labels: string[]; docker_context: string | null }
  token?: string
  application?: boolean
  code: string
  trusted_workflows: boolean
}

export interface CiIntegration { provider: CiRunnerProvider; connected: boolean; prepared?: boolean; instance: string | null; accounts: string[]; issuer?: string | null; subject?: string | null }
export interface CiRepository { owner: string; repository: string; project_id: number | null; full_name: string }
export interface IntegrationStart { provider: CiRunnerProvider; instance?: string; client_id?: string; client_secret?: string; public_app?: boolean; code: string }
export interface IntegrationFinish { state: string; code?: string; installation_id?: number }
export interface PasskeyMetadata {
  provider: string | null
  os: string | null
  registered_at: number
  attachment: "platform" | "cross-platform" | null
  transports: string[]
}
export interface PasskeyStatus { origin: string | null; signedIn: boolean; metadata: PasskeyMetadata | null }
export function parsePasskeyStatus(value: unknown): PasskeyStatus {
  if (!isObject(value) || !orNull(isString)(value.origin) || !isBoolean(value.signedIn)) fail("invalid passkey status")
  const data = value.metadata
  let metadata: PasskeyMetadata | null = null
  if (isObject(data) && orNull(isString)(data.provider) && orNull(isString)(data.os) &&
      isNumber(data.registered_at) && (data.attachment === null || data.attachment === "platform" || data.attachment === "cross-platform") &&
      isStringList(data.transports)) {
    metadata = { provider: data.provider, os: data.os, registered_at: data.registered_at, attachment: data.attachment, transports: data.transports }
  }
  return { origin: value.origin, signedIn: value.signedIn, metadata }
}
export interface IntegrationRedirect { url?: string; manifest?: Record<string, unknown>; connected?: boolean; forgejo_setup?: boolean }
export function parseIntegrations(value: unknown): CiIntegration[] {
  if (!Array.isArray(value)) fail("invalid integrations")
  return value.map(item=>{
    if (!isObject(item) || !["github","gitlab","gitea","forgejo"].includes(String(item.provider)) || !isBoolean(item.connected) || !orNull(isString)(item.instance) || !isStringList(item.accounts)) fail("invalid integration")
    return {provider:item.provider as CiRunnerProvider,connected:item.connected,prepared:item.prepared===true,instance:item.instance,accounts:item.accounts,issuer:orNull(isString)(item.issuer)?item.issuer:null,subject:orNull(isString)(item.subject)?item.subject:null}
  })
}
export function parseCiRepositories(value: unknown): CiRepository[] {
  if (!Array.isArray(value)) fail("invalid repositories")
  return value.map(item=>{
    if (!isObject(item) || !isString(item.owner) || !isString(item.repository) || !isString(item.full_name) || !orNull(isNumber)(item.project_id)) fail("invalid repository")
    return {owner:item.owner,repository:item.repository,full_name:item.full_name,project_id:item.project_id}
  })
}
export function parseIntegrationRedirect(value: unknown): IntegrationRedirect {
  if (!isObject(value)) fail("invalid authorization")
  if (value.connected === true) return {connected:true}
  if (value.forgejo_setup === true) return {forgejo_setup:true}
  if (!isString(value.url)) fail("invalid authorization URL")
  const url = new URL(value.url)
  if (url.protocol !== "https:" || url.username || url.password) fail("invalid authorization origin")
  if (value.manifest !== undefined && (!isObject(value.manifest) || url.origin !== "https://github.com" || url.pathname !== "/settings/apps/new")) fail("invalid GitHub App manifest")
  return {url:url.href, manifest:isObject(value.manifest)?value.manifest:undefined}
}
export interface Machine {
  id: number
  name: string
  host: string
  ssh_port: number
  ssh_user: string
  mac: string | null
  power_method: PowerMethod
  wol_target: string | null
  wol_port: number | null
  color: string | null
  created_at: number
  updated_at: number
  status: MachineStatus
  ssh: SshSummary
  ci_runner?: CiRunnerView
}

/** What `POST /api/machines` and `PUT /api/machines/{id}` take. */
export interface MachineInput {
  name: string
  host: string
  ssh_user: string
  ssh_port?: number
  mac?: string | null
  power_method?: PowerMethod
  wol_target?: string | null
  wol_port?: number | null
  color?: string | null
}

export interface WakeReport {
  sent_to: string[]
  failed: { target: string; error: string }[]
}

/** How an agent session keeps its machine awake: fully, idle sleep only, or not. */
export type Awake = "full" | "idle" | "no"

/** A tmux session on a machine. Times are Unix seconds. */
export interface TmuxSession {
  name: string
  created_at: number
  activity_at: number
  /** How many clients (terminals) are attached right now. */
  attached: number
  windows: number
  /** False once an agent has exited (a shell's session ends with its shell). */
  running: boolean
  /** Once exited; tmux can take a moment to know it. */
  exit_status: number | null
  /** The agent profile it was started with; null for a shell. */
  profile: number | null
  keep_awake: Awake | null
  /** Whether `--remote-control` was requested for this session; null when unset or unsupported. */
  remote_control: boolean | null
  claude_usage?: AgentUsage
}

export interface UsageBucket {
  id: string
  name: string
  window: string
  remaining_percent: number
  reset_time: string | null
  description: string | null
}

export interface UsageGroup {
  name: string
  description: string | null
  buckets: UsageBucket[]
}

export interface AgentUsage {
  agent: string
  description: string | null
  groups: UsageGroup[]
}

/** A command that runs in a session: an agent, or anything else. */
export interface Profile {
  id: number
  /** `claude`, `agy`, `codex`, `opencode` or `copilot` for a built-in profile, which can be reset but not deleted. */
  builtin: string | null
  name: string
  /** An absolute path, or a command name the login shell finds. */
  program: string
  /** `{session}` and `{machine}` stand for the session's and the machine's names. */
  args: string[]
  /** `~`, `~/…` or an absolute path on the machine. */
  folder: string
  env: Record<string, string>
  keep_awake: boolean
  login_hint: string
  remote_hint: string
  created_at: number
  updated_at: number
}

/** What `POST /api/profiles` and `PUT /api/profiles/{id}` take. */
export interface ProfileInput {
  name: string
  program: string
  args: string[]
  folder: string
  env: Record<string, string>
  keep_awake: boolean
  login_hint: string
  remote_hint: string
}

/** A session to start: the login shell, or a profile's program. */
export interface NewSession {
  name: string
  profile?: number | null
  /** Where it starts; by default the profile's folder, or `~/c0d3r`. */
  folder?: string | null
  /** Override `--remote-control` for supported agent profiles. */
  remote_control?: boolean
  /** Start from an earlier conversation (`resumeKind` says who can). */
  resume?: boolean
}

/** The session names lan-c0d3r makes and accepts (the server checks too). */
export const SESSION_NAME = /^[A-Za-z0-9][A-Za-z0-9_-]{0,39}$/
export const SESSION_NAME_RULE =
  "a letter or digit, then up to 39 letters, digits, _ or -"

/**
 * An error the server reported, with the input field at fault if any, and a
 * code for SSH failures (`host_key_changed`, `key_refused`, `unreachable`…)
 * and for signing in (`wrong_code`, `locked_out`, `signed_out`…).
 */
export class ApiError extends Error {
  readonly status: number
  readonly field: string | null
  readonly code: string | null
  /** After too many wrong codes: when the gateway checks codes again. */
  readonly lockedUntil: number | null

  constructor(
    status: number,
    message: string,
    field: string | null = null,
    code: string | null = null,
    lockedUntil: number | null = null,
  ) {
    super(message)
    this.name = "ApiError"
    this.status = status
    this.field = field
    this.code = code
    this.lockedUntil = lockedUntil
  }
}

/** Transport errors are reported once by the application-wide connection toast.
 * A write may have reached the gateway before the response was lost. */
export const CONNECTION_ERROR = "the server is unreachable"
export const UNCONFIRMED_REQUEST = "Request not confirmed. Check its result before retrying."
export const isConnectionError = (error: unknown): boolean => error instanceof ApiError && error.status === 0
export const ACCESS_ERROR = "gateway access needs to be restored"
export const isConnectionMessage = (message: string): boolean => message === CONNECTION_ERROR || message === ACCESS_ERROR

/** The codes that mean this browser must sign in (or set lan-c0d3r up) again. */
export const SIGNED_OUT_CODES: readonly string[] = ["signed_out", "setup_required"]

export type ConnectionIssue = "network" | "access"
export const HEALTH_TIMEOUT_MS = 5_000
export const STATUS_TIMEOUT_MS = 12_000
export const READ_TIMEOUT_MS = 30_000
const ACCESS_CODE = "gateway_access_required"

class GatewayAccessChallenge extends ApiError {
  constructor(message: string, readonly renewUrl: string | null) {
    super(0, message, null, ACCESS_CODE)
  }
}

export type Fetch = (input: string, init?: RequestInit) => Promise<Response>

const browserFetch: Fetch = (input, init) => fetch(input, init)

type Json = Record<string, unknown>

function isObject(value: unknown): value is Json {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function fail(what: string): never {
  throw new Error(`unexpected response from the server: ${what}`)
}

function field<T>(object: Json, name: string, check: (value: unknown) => value is T, what: string): T {
  const value = object[name]
  if (!check(value)) fail(`${name} is not ${what}`)
  return value
}

const isString = (value: unknown): value is string => typeof value === "string"
const isNumber = (value: unknown): value is number => typeof value === "number"
const isBoolean = (value: unknown): value is boolean => typeof value === "boolean"
const orNull =
  <T>(check: (value: unknown) => value is T) =>
  (value: unknown): value is T | null =>
    value === null || check(value)

const REACHABILITY: readonly string[] = ["unknown", "online", "no_ssh", "offline", "unresolved"]
const isReachability = (value: unknown): value is Reachability =>
  isString(value) && REACHABILITY.includes(value)
const isPowerMethod = (value: unknown): value is PowerMethod => value === "wol" || value === "none"
const isAwake = (value: unknown): value is Awake => value === "full" || value === "idle" || value === "no"

export function parseHost(value: unknown) {
  if (!isObject(value) || !Array.isArray(value.interfaces)) fail("invalid host overview")
  const memory = value.memory
  if (memory !== null && !isObject(memory)) fail("invalid host memory")
  return {
    hostname: field(value, "hostname", orNull(isString), "a name or null"),
    os: field(value, "os", isString, "a string"),
    arch: field(value, "arch", isString, "a string"),
    kernel: field(value, "kernel", orNull(isString), "a string or null"),
    cores: field(value, "cores", isNumber, "a number"),
    core_usage: Array.isArray(value.core_usage) ? value.core_usage.map((core) => {
      if (!isObject(core)) fail("invalid CPU core")
      return {
        id: field(core, "id", isNumber, "a number"),
        usage: field(core, "usage", orNull(isNumber), "a percentage or null"),
      }
    }) : [],
    history: Array.isArray(value.history) ? value.history.map((point) => {
      if (!isObject(point)) fail("invalid history sample")
      return {
        age: field(point, "age", isNumber, "seconds"),
        cpu: field(point, "cpu", orNull(isNumber), "a percentage or null"),
        memory: field(point, "memory", orNull(isNumber), "a percentage or null"),
        temperature: field(point, "temperature", orNull(isNumber), "degrees or null"),
      }
    }) : [],
    uptime: field(value, "uptime", orNull(isNumber), "seconds or null"),
    cpu: field(value, "cpu", orNull(isNumber), "a percentage or null"),
    temperature: field(value, "temperature", orNull(isNumber), "degrees or null"),
    memory: memory === null ? null : {
      total: field(memory, "total", isNumber, "bytes"),
      used: field(memory, "used", isNumber, "bytes"),
    },
    interfaces: value.interfaces.map((link) => {
      if (!isObject(link)) fail("invalid network interface")
      return {
        name: field(link, "name", isString, "a string"),
        mac: isString(link.mac) ? link.mac : null,
        addresses: isStringList(link.addresses) ? link.addresses : [],
        state: field(link, "state", isString, "a string"),
        received: field(link, "received", orNull(isNumber), "bytes or null"),
        sent: field(link, "sent", orNull(isNumber), "bytes or null"),
        history: Array.isArray(link.history) ? link.history.map((point) => {
          if (!isObject(point)) fail("invalid traffic sample")
          return {
            age: field(point, "age", isNumber, "seconds"),
            rx: field(point, "rx", orNull(isNumber), "bytes per second or null"),
            tx: field(point, "tx", orNull(isNumber), "bytes per second or null"),
          }
        }) : [],
      }
    }),
  }
}

export interface UpdatePreferences {
  automatic: boolean
  prerelease: boolean
}

export function parseUpdates(value: unknown) {
  if (!isObject(value) || !isObject(value.settings)) fail("Missing update settings")
  const { release, job } = value
  if (release !== null && !isObject(release)) fail("Invalid release")
  if (job !== null && !isObject(job)) fail("Invalid update status")
  return {
    current: field(value, "current", isString, "a version"),
    ready: field(value, "ready", isBoolean, "a boolean"),
    checked: field(value, "checked", isNumber, "a timestamp"),
    error: field(value, "error", orNull(isString), "an error or null"),
    settings: {
      automatic: field(value.settings, "automatic", isBoolean, "a boolean"),
      prerelease: field(value.settings, "prerelease", isBoolean, "a boolean"),
    },
    job: job && {
      target: field(job, "target", isString, "a version"),
      phase: field(job, "phase", isString, "an update phase"),
      busy: field(job, "busy", isBoolean, "a boolean"),
    },
    release: release && {
      version: field(release, "version", isString, "a version"),
      prerelease: field(release, "prerelease", isBoolean, "a boolean"),
      notes: field(release, "notes", isString, "release notes"),
      available: field(release, "available", isBoolean, "a boolean"),
      signed_assets: field(release, "signed_assets", isBoolean, "a boolean"),
    },
  }
}

/** Checks the shape of a health response. */
export function parseHealth(value: unknown): Health {
  if (!isObject(value)) fail("health is not a JSON object")
  const { status, version } = value
  // Strangers are not told the version.
  if (typeof status !== "string" || (version !== undefined && typeof version !== "string")) {
    fail("health has no status, or a bad version")
  }
  return { status, version: version ?? "" }
}

export function parseStatus(value: unknown): MachineStatus {
  if (!isObject(value)) fail("status is not an object")
  return {
    state: field(value, "state", isReachability, "a known state"),
    checked_at: field(value, "checked_at", orNull(isNumber), "a number or null"),
    latency_ms: field(value, "latency_ms", orNull(isNumber), "a number or null"),
    address: field(value, "address", orNull(isString), "a string or null"),
    ssh_banner: field(value, "ssh_banner", orNull(isString), "a string or null"),
    detail: field(value, "detail", orNull(isString), "a string or null"),
    seen_mac: field(value, "seen_mac", orNull(isString), "a string or null"),
    waking: field(value, "waking", isBoolean, "a boolean"),
  }
}

const SSH_STATES: readonly string[] = ["needs_host_key", "host_key_changed", "needs_key", "ready"]
const isSshState = (value: unknown): value is SshState => isString(value) && SSH_STATES.includes(value)
const INSTALL_STATES: readonly string[] = ["running", "succeeded", "failed"]
const isInstallState = (value: unknown): value is InstallState =>
  isString(value) && INSTALL_STATES.includes(value)
const isStringList = (value: unknown): value is string[] => Array.isArray(value) && value.every(isString)

function parseTool(value: unknown): Tool | null {
  if (value === null) return null
  if (!isObject(value)) fail("a tool is not an object")
  return {
    path: field(value, "path", isString, "a string"),
    version: field(value, "version", orNull(isString), "a string or null"),
  }
}

function parseSleep(value: unknown): SleepCommand | null {
  if (value === null) return null
  if (!isObject(value)) fail("sleep is not an object")
  if (value.method === "pmset") return { method: "pmset", pmset: field(value, "pmset", isString, "a string") }
  if (value.method === "sudo_systemctl") {
    return {
      method: "sudo_systemctl",
      sudo: field(value, "sudo", isString, "a string"),
      systemctl: field(value, "systemctl", isString, "a string"),
    }
  }
  fail("sleep has an unknown method")
}

function parseKeepAwake(value: unknown): KeepAwake | null {
  if (value === null) return null
  if (!isObject(value)) fail("keep_awake is not an object")
  if (value.method === "caffeinate") {
    return { method: "caffeinate", caffeinate: field(value, "caffeinate", isString, "a string") }
  }
  if (value.method === "systemd_inhibit") {
    const what = value.what
    if (what !== "sleep_and_idle" && what !== "idle") fail("keep_awake has an unknown what")
    return { method: "systemd_inhibit", inhibit: field(value, "inhibit", isString, "a string"), what }
  }
  fail("keep_awake has an unknown method")
}

function parseScreenInfo(value: unknown): ScreenInfo | null {
  if (value === null || value === undefined) return null
  if (!isObject(value)) fail("screen is not an object")
  const ports = value.vnc_other_ports
  if (!Array.isArray(ports) || !ports.every((p): p is number => typeof p === "number" && Number.isInteger(p))) {
    fail("vnc_other_ports is not a list of integers")
  }
  return {
    vnc_5900: field(value, "vnc_5900", isBoolean, "a boolean"),
    vnc_5900_ipv6: field(value, "vnc_5900_ipv6", isBoolean, "a boolean"),
    vnc_other_ports: ports,
    rdp_3389: field(value, "rdp_3389", isBoolean, "a boolean"),
    session_type: field(value, "session_type", orNull(isString), "a string or null"),
  }
}

export function parseCapabilities(value: unknown): Capabilities | null {
  if (value === null) return null
  if (!isObject(value)) fail("capabilities is not an object")
  const tools = value.tools
  if (!isObject(tools)) fail("tools is not an object")
  const text = (name: string) => field(value, name, orNull(isString), "a string or null")
  // Absent from what was detected before lan-c0d3r looked for it.
  const locale = value.locale ?? null
  if (!orNull(isString)(locale)) fail("locale is not a string or null")
  return {
    detected_at: field(value, "detected_at", isNumber, "a number"),
    os: field(value, "os", isString, "a string"),
    os_name: text("os_name"),
    windows_helper: value.windows_helper === true,
    windows_managed_helper: value.windows_managed_helper === true,
    windows_opencode_helper: value.windows_opencode_helper === true,
    windows_copilot_helper: value.windows_copilot_helper === true,
    os_version: text("os_version"),
    kernel: text("kernel"),
    arch: field(value, "arch", isString, "a string"),
    hostname: text("hostname"),
    user: text("user"),
    admin: field(value, "admin", isBoolean, "a boolean"),
    shell: text("shell"),
    console_user: text("console_user"),
    tools: Object.fromEntries(TOOL_NAMES.map((name) => [name, parseTool(tools[name] ?? null)])) as Record<
      ToolName,
      Tool | null
    >,
    colima_running: field(value, "colima_running", orNull(isBoolean), "a boolean or null"),
    docker_context: text("docker_context"),
    docker_contexts: field(value, "docker_contexts", isStringList, "a list of strings"),
    sleep: parseSleep(value.sleep ?? null),
    locale,
    keep_awake: parseKeepAwake(value.keep_awake ?? null),
    screen: parseScreenInfo(value.screen ?? null),
  }
}

function parseScreenSetupScript(value: unknown): ScreenSetupScript {
  if (!isObject(value)) fail("screen setup script is not an object")
  return {
    path: field(value, "path", isString, "a string"),
    run_command: field(value, "run_command", isString, "a string"),
    script: field(value, "script", isString, "a string"),
  }
}

function parseWayvncService(value: unknown): { path: string } {
  if (!isObject(value)) fail("wayvnc service response is not an object")
  return { path: field(value, "path", isString, "a string") }
}

export function parseSshSummary(value: unknown): SshSummary {
  if (!isObject(value)) fail("ssh is not an object")
  const tmuxInstall = value.tmux_install ?? null
  if (!orNull(isInstallState)(tmuxInstall)) fail("tmux_install is not a known install state")
  return {
    state: field(value, "state", isSshState, "a known SSH state"),
    key_verified_at: field(value, "key_verified_at", orNull(isNumber), "a number or null"),
    capabilities: parseCapabilities(value.capabilities ?? null),
    tmux_install: tmuxInstall,
  }
}

export function parseTmuxInstall(value: unknown): TmuxInstall {
  if (!isObject(value)) fail("tmux install is not an object")
  return {
    state: field(value, "state", isInstallState, "a known install state"),
    command: field(value, "command", isString, "a string"),
    log: field(value, "log", isString, "a string"),
    truncated: field(value, "truncated", isBoolean, "a boolean"),
    error: field(value, "error", orNull(isString), "a string or null"),
    started_at: field(value, "started_at", isNumber, "a number"),
    finished_at: field(value, "finished_at", orNull(isNumber), "a number or null"),
  }
}

export function parseOptionalTmuxInstall(value: unknown): TmuxInstall | null {
  return value === null ? null : parseTmuxInstall(value)
}

export function parseEnrollment(value: unknown): Enrollment {
  if (!isObject(value)) fail("enrollment is not an object")
  const host = value.host_key
  if (!isObject(host)) fail("host_key is not an object")
  const text = (name: string) => field(value, name, orNull(isString), "a string or null")
  return {
    ...parseSshSummary(value),
    public_key: field(value, "public_key", isString, "a string"),
    key_fingerprint: field(value, "key_fingerprint", isString, "a string"),
    key_created_at: field(value, "key_created_at", isNumber, "a number"),
    line: text("line"),
    install_command: text("install_command"),
    gateway_address: text("gateway_address"),
    gateway_address_error: text("gateway_address_error"),
    host_key: {
      pinned: field(host, "pinned", orNull(isString), "a string or null"),
      pinned_at: field(host, "pinned_at", orNull(isNumber), "a number or null"),
      offered: field(host, "offered", orNull(isString), "a string or null"),
      offered_at: field(host, "offered_at", orNull(isNumber), "a number or null"),
    },
    fingerprint_command: field(value, "fingerprint_command", isString, "a string"),
  }
}

export function parseRotation(value: unknown): Rotation {
  if (!isObject(value)) fail("rotation is not an object")
  return {
    removed_lines: field(value, "removed_lines", isNumber, "a number"),
    warning: field(value, "warning", orNull(isString), "a string or null"),
  }
}

export function parseCiRunner(value: unknown): CiRunnerView {
  if (!isObject(value)) fail("CI runner is not an object")
  const state = field(value, "state", isString, "a runner state")
  const mode = field(value, "mode", orNull(isString), "a runner mode or null")
  if (!["disabled", "starting", "idle", "running_job", "draining", "unknown", "failed"].includes(state)) fail("unknown CI runner state")
  if (mode !== null && mode !== "container" && mode !== "native") fail("unknown CI runner mode")
  const provider = value.provider === undefined ? undefined : field(value, "provider", orNull(isString), "a CI provider or null")
  if (provider != null && provider !== "github" && provider !== "gitlab" && provider !== "gitea" && provider !== "forgejo") fail("unknown CI runner provider")
  return { ...(provider === undefined ? {} : { provider }), state: state as CiRunnerState, mode: mode as CiRunnerMode | null, enabled: field(value, "enabled", isBoolean, "a boolean"), name: field(value, "name", orNull(isString), "a string or null"), message: field(value, "message", orNull(isString), "a string or null") }
}

export function parseMachine(value: unknown): Machine {
  if (!isObject(value)) fail("machine is not an object")
  return {
    id: field(value, "id", isNumber, "a number"),
    name: field(value, "name", isString, "a string"),
    host: field(value, "host", isString, "a string"),
    ssh_port: field(value, "ssh_port", isNumber, "a number"),
    ssh_user: field(value, "ssh_user", isString, "a string"),
    mac: field(value, "mac", orNull(isString), "a string or null"),
    power_method: field(value, "power_method", isPowerMethod, "wol or none"),
    wol_target: field(value, "wol_target", orNull(isString), "a string or null"),
    wol_port: field(value, "wol_port", orNull(isNumber), "a number or null"),
    color: value.color === undefined ? null : field(value, "color", orNull(isString), "a string or null"),
    created_at: field(value, "created_at", isNumber, "a number"),
    updated_at: field(value, "updated_at", isNumber, "a number"),
    status: parseStatus(value.status),
    ssh: parseSshSummary(value.ssh),
    ...(value.ci_runner === undefined ? {} : { ci_runner: parseCiRunner(value.ci_runner) }),
  }
}

export function parseMachines(value: unknown): Machine[] {
  if (!Array.isArray(value)) fail("machines is not a list")
  return value.map(parseMachine)
}

export function parseWakeReport(value: unknown): WakeReport {
  if (!isObject(value)) fail("wake report is not an object")
  const sentTo = value.sent_to
  const failed = value.failed
  if (!Array.isArray(sentTo) || !sentTo.every(isString)) fail("sent_to is not a list of strings")
  if (!Array.isArray(failed)) fail("failed is not a list")
  return {
    sent_to: sentTo,
    failed: failed.map((failure) => {
      if (!isObject(failure)) fail("a failure is not an object")
      return {
        target: field(failure, "target", isString, "a string"),
        error: field(failure, "error", isString, "a string"),
      }
    }),
  }
}

export function parseSession(value: unknown): TmuxSession {
  if (!isObject(value)) fail("a session is not an object")
  const name = field(value, "name", isString, "a string")
  if (!SESSION_NAME.test(name)) fail("a session name is not valid")
  return {
    name,
    created_at: field(value, "created_at", isNumber, "a number"),
    activity_at: field(value, "activity_at", isNumber, "a number"),
    attached: field(value, "attached", isNumber, "a number"),
    windows: field(value, "windows", isNumber, "a number"),
    running: field(value, "running", isBoolean, "a boolean"),
    exit_status: field(value, "exit_status", orNull(isNumber), "a number or null"),
    profile: field(value, "profile", orNull(isNumber), "a number or null"),
    keep_awake: field(value, "keep_awake", orNull(isAwake), "full, idle, no or null"),
    ...(value.claude_usage ? { claude_usage: parseUsage(value.claude_usage) } : {}),
    remote_control:
      value.remote_control === undefined
        ? null
        : field(value, "remote_control", orNull(isBoolean), "a boolean or null"),
  }
}

export function parseSessions(value: unknown): TmuxSession[] {
  if (!Array.isArray(value)) fail("the session list is not an array")
  return value.map(parseSession)
}

export function parseUsage(value: unknown): AgentUsage {
  if (!isObject(value)) fail("usage is not an object")
  const rawGroups = value.groups
  if (!Array.isArray(rawGroups)) fail("usage groups is not an array")
  return {
    agent: field(value, "agent", isString, "a string"),
    description: field(value, "description", orNull(isString), "a string or null"),
    groups: rawGroups.map((group) => {
      if (!isObject(group)) fail("usage group is not an object")
      const rawBuckets = group.buckets
      if (!Array.isArray(rawBuckets)) fail("usage buckets is not an array")
      return {
        name: field(group, "name", isString, "a string"),
        description: field(group, "description", orNull(isString), "a string or null"),
        buckets: rawBuckets.map((bucket) => {
          if (!isObject(bucket)) fail("usage bucket is not an object")
          return {
            id: field(bucket, "id", isString, "a string"),
            name: field(bucket, "name", isString, "a string"),
            window: field(bucket, "window", isString, "a string"),
            remaining_percent: field(bucket, "remaining_percent", isNumber, "a number"),
            reset_time: field(bucket, "reset_time", orNull(isString), "a string or null"),
            description: field(bucket, "description", orNull(isString), "a string or null"),
          }
        }),
      }
    }),
  }
}

export function parseProfile(value: unknown): Profile {
  if (!isObject(value)) fail("a profile is not an object")
  const env = value.env
  if (!isObject(env) || !Object.values(env).every(isString)) fail("env is not an object of strings")
  return {
    id: field(value, "id", isNumber, "a number"),
    builtin: field(value, "builtin", orNull(isString), "a string or null"),
    name: field(value, "name", isString, "a string"),
    program: field(value, "program", isString, "a string"),
    args: field(value, "args", isStringList, "a list of strings"),
    folder: field(value, "folder", isString, "a string"),
    env: { ...(env as Record<string, string>) },
    keep_awake: field(value, "keep_awake", isBoolean, "a boolean"),
    login_hint: field(value, "login_hint", isString, "a string"),
    remote_hint: field(value, "remote_hint", isString, "a string"),
    created_at: field(value, "created_at", isNumber, "a number"),
    updated_at: field(value, "updated_at", isNumber, "a number"),
  }
}

export function parseProfiles(value: unknown): Profile[] {
  if (!Array.isArray(value)) fail("the profile list is not an array")
  return value.map(parseProfile)
}

/** The links on a session's screen, latest first. */
export function parseLinks(value: unknown): string[] {
  if (!isObject(value)) fail("links is not an object")
  return field(value, "links", isStringList, "a list of strings")
}

/**
 * The WebSocket address that attaches a terminal of `cols` × `rows` to a
 * session, on the server the page came from.
 */
export const LOCAL_HOST_ID = -1

export function attachUrl(
  page: { protocol: string; host: string },
  machineId: number,
  name: string | null,
  cols: number,
  rows: number,
): string {
  const scheme = page.protocol === "https:" ? "wss:" : "ws:"
  const path = machineId === LOCAL_HOST_ID && name === null ? "/api/host/shell" :
    `/api/machines/${encodeURIComponent(String(machineId))}` +
    (name === null ? "/host-shell" : `/sessions/${encodeURIComponent(name)}/attach`)
  return `${scheme}//${page.host}${path}?cols=${cols}&rows=${rows}`
}

/** The WebSocket address that bridges noVNC to a machine's local VNC server. */
export function screenUrl(page: { protocol: string; host: string }, machineId: number): string {
  const scheme = page.protocol === "https:" ? "wss:" : "ws:"
  return `${scheme}//${page.host}/api/machines/${encodeURIComponent(String(machineId))}/screen`
}

/** Turns an error response into an `ApiError`. */
export function errorFrom(status: number, body: unknown): ApiError {
  if (isObject(body) && typeof body.error === "string") {
    return new ApiError(
      status,
      body.error,
      typeof body.field === "string" ? body.field : null,
      typeof body.code === "string" ? body.code : null,
      typeof body.locked_until === "number" ? body.locked_until : null,
    )
  }
  return new ApiError(status, `the server answered HTTP ${status}`)
}

async function send<T>(
  fetchFn: Fetch,
  method: string,
  path: string,
  parse: (value: unknown) => T,
  body?: unknown,
  signedOut: () => void = () => undefined,
): Promise<T> {
  const headers: Record<string, string> = { accept: "application/json" }
  const reading = method === "GET" || method === "HEAD"
  if (reading) headers["X-Intergate-Renew"] = "1"
  // An API request is not a browser navigation. Do not follow an access
  // proxy's cross-origin sign-in redirect (or send a mutation to a new URL).
  const init: RequestInit = { method, headers, redirect: "manual", credentials: "same-origin", ...(reading ? { cache: "no-store" } : {}) }
  if (body instanceof Blob) {
    headers["content-type"] = "application/octet-stream"
    if (body instanceof File) headers["X-Lan-C0d3r-Filename"] = encodeURIComponent(body.name)
    init.body = body
  } else if (body !== undefined) {
    headers["content-type"] = "application/json"
    init.body = JSON.stringify(body)
  }
  const unavailable = (issue: ConnectionIssue = "network") => new ApiError(
    0, reading ? issue === "access" ? ACCESS_ERROR : CONNECTION_ERROR : UNCONFIRMED_REQUEST,
    null, issue === "access" ? ACCESS_CODE : null,
  )
  // Cap both waiting for headers and consuming the response body. A proxy may
  // leave a dead tunnel's request open even after the gateway is back.
  // Never apply a read deadline to a long-running mutation or replay it.
  const controller = reading ? new AbortController() : null
  let timer: ReturnType<typeof setTimeout> | undefined
  if (controller) init.signal = controller.signal
  const readResponse = async () => {
    const response = await fetchFn(path, init)
    if (response.type === "opaqueredirect" || response.redirected || (response.status >= 300 && response.status < 400)) {
      throw unavailable("access")
    }
    return { response, text: await response.text() }
  }
  let response: Response
  let text: string
  try {
    const request = readResponse()
    const result = controller ? await Promise.race([
      request,
      new Promise<never>((_, reject) => {
        const deadline = path === "/api/health" ? HEALTH_TIMEOUT_MS :
          path === "/api/machines" || path === "/api/auth" ? STATUS_TIMEOUT_MS : READ_TIMEOUT_MS
        timer = setTimeout(() => {
          reject(unavailable())
          controller.abort()
        }, deadline)
      }),
    ]) : await request
    response = result.response
    text = result.text
  } catch (error) {
    if (isConnectionError(error)) throw error
    throw unavailable()
  } finally {
    if (timer !== undefined) clearTimeout(timer)
  }
  let payload: unknown = null
  if (text) {
    try {
      payload = JSON.parse(text)
    } catch {
      payload = null
    }
  }
  if (!response.ok) {
    // The opt-in protected-tunnel challenge is distinct from the gateway's
    // own signed_out response. Only safe reads may perform the handshake.
    if (response.status === 401) {
      const jsonChallenge = isObject(payload) && payload.code === "intergate_access_required"
      const headChallenge = method === "HEAD" && response.headers.get("x-intergate-access-required") === "1"
      if (jsonChallenge || headChallenge) {
        const url = isObject(payload) && typeof payload.renew_url === "string" ? payload.renew_url : response.headers.get("x-intergate-renew-url")
        throw new GatewayAccessChallenge(reading ? ACCESS_ERROR : UNCONFIRMED_REQUEST, reading ? url : null)
      }
    }
    // A proxy error page is not evidence that the lan-c0d3r gateway answered.
    // Preserve structured backend SSH errors. Health itself cannot report one.
    if ([502, 503, 504].includes(response.status) && (payload === null || path === "/api/health")) throw unavailable()
    if ([401, 403].includes(response.status) && payload === null &&
        (response.headers.get("content-type")?.includes("text/html") || /^\s*<!doctype html|^\s*<html/i.test(text))) {
      throw unavailable("access")
    }
    const error = errorFrom(response.status, payload)
    if (response.status === 401 && error.code !== null && SIGNED_OUT_CODES.includes(error.code)) signedOut()
    throw error
  }
  // Some access proxies serve a login page with HTTP 200 instead of JSON.
  if (payload === null && (/text\/html/i.test(response.headers.get("content-type") ?? "") || /^\s*(?:<!doctype html|<html)/i.test(text))) {
    throw unavailable(/sign[- ]?in|log[- ]?in/i.test(text) ? "access" : "network")
  }
  try {
    return parse(payload)
  } catch (error) {
    // An unexpected response from the health endpoint is not a live gateway.
    if (path === "/api/health") throw unavailable()
    throw error
  }
}

const nothing = (): void => undefined

export interface StagedFile {
  path: string
  size: number
}

export function parseStagedFile(value: unknown): StagedFile {
  if (!isObject(value)) fail("file staging result is not an object")
  const path = field(value, "path", isString, "a string")
  const size = field(value, "size", isNumber, "a number")
  if (!(/^(?:\/|[A-Za-z]:\\)/.test(path)) || /[\u0000-\u001f\u007f-\u009f\u2028-\u202e\u2066-\u2069]/u.test(path) ||
      !Number.isSafeInteger(size) || size < 0) fail("invalid staged path or size")
  return { path, size }
}

export interface FileRequest {
  session: string | null
  root: string | null
  path: string
  save?: { text: string; revision: string }
}

export function parseFiles(value: unknown) {
  if (!isObject(value) || !isString(value.root)) fail("invalid working directory")
  const root = value.root
  if (Array.isArray(value.entries)) {
    const entries = value.entries.map((entry: unknown) => {
      if (!isObject(entry) || !isString(entry.name) || !isBoolean(entry.directory)) fail("invalid file entry")
      return { name: entry.name, directory: entry.directory }
    })
    entries.sort((a, b) => Number(b.directory) - Number(a.directory) || a.name.localeCompare(b.name))
    return { root, entries }
  }
  if (!isString(value.text) || !isString(value.revision)) fail("invalid file content")
  return { root, text: value.text, revision: value.revision }
}

export interface MachineResources {
  cpu: number | null
  gpu: number | null
  memory: number | null
  disk: number | null
}

export function parseResources(value: unknown): MachineResources {
  if (!isObject(value)) return fail("invalid resource sample")
  const percent = (n: unknown) => n === null || (isNumber(n) && Number.isInteger(n) && n >= 0 && n <= 100)
    ? n : fail("invalid resource percentage")
  return { cpu: percent(value.cpu), gpu: percent(value.gpu), memory: percent(value.memory), disk: percent(value.disk) }
}

export interface Api {
  files(id: number, input: FileRequest): Promise<ReturnType<typeof parseFiles>>
  host(): Promise<ReturnType<typeof parseHost>>
  updates(): Promise<ReturnType<typeof parseUpdates>>
  checkUpdates(): Promise<ReturnType<typeof parseUpdates>>
  saveUpdates(input: UpdatePreferences): Promise<ReturnType<typeof parseUpdates>>
  installUpdate(version: string, code: string): Promise<void>
  health(): Promise<Health>
  listMachines(): Promise<Machine[]>
  getMachine(id: number): Promise<Machine>
  listIntegrations(): Promise<CiIntegration[]>
  startIntegration(input: IntegrationStart): Promise<IntegrationRedirect>
  completeForgejo(audience: string, code: string): Promise<IntegrationRedirect>
  finishIntegration(input: IntegrationFinish): Promise<IntegrationRedirect>
  disconnectIntegration(provider: CiRunnerProvider, code: string): Promise<IntegrationRedirect>
  integrationRepositories(provider: CiRunnerProvider): Promise<CiRepository[]>
  enableCiRunner(id: number, input: CiRunnerRequest): Promise<CiRunnerView>
  disableCiRunner(id: number): Promise<CiRunnerView>
  revokeCiRunner(id: number, code: string): Promise<CiRunnerView>
  createMachine(input: MachineInput): Promise<Machine>
  updateMachine(id: number, input: MachineInput): Promise<Machine>
  /** With `removeLine`, lan-c0d3r' line is removed from the machine first. */
  deleteMachine(id: number, removeLine?: boolean): Promise<void>
  wakeMachine(id: number): Promise<WakeReport>
  machineResources(id: number): Promise<MachineResources>
  checkMachine(id: number): Promise<Machine>
  sleepMachine(id: number): Promise<void>
  getSsh(id: number): Promise<Enrollment>
  scanHostKey(id: number): Promise<Enrollment>
  /** Pins the fetched host key; `fingerprint` is the one the user compared. */
  pinHostKey(id: number, fingerprint: string): Promise<Enrollment>
  enrollSsh(id: number, input: { user: string; host: string; port: number; fingerprint: string; password: string; windows: boolean; code: string }): Promise<Enrollment>
  detect(id: number): Promise<Enrollment>
  /** Returns the reviewed x11vnc systemd setup script without writing to the host. */
  getScreenSetupScript(id: number): Promise<ScreenSetupScript>
  /** Copies the reviewed x11vnc setup script to the host (`0600`, no symlinks). */
  stageScreenSetupScript(id: number): Promise<ScreenSetupScript>
  /** Creates and enables `~/.config/systemd/user/wayvnc.service` (no `sudo`). */
  enableWayvncService(id: number): Promise<{ path: string }>
  passkeyStatus(): Promise<PasskeyStatus>
  beginPasskey(code: string, provider?: string): Promise<{ publicKey: PublicKeyCredentialCreationOptionsJSON }>
  finishPasskey(credential: ReturnType<PublicKeyCredential["toJSON"]>): Promise<void>
  beginRemoval(code: string): Promise<{ publicKey: PublicKeyCredentialRequestOptionsJSON }>
  finishRemoval(credential: ReturnType<PublicKeyCredential["toJSON"]>): Promise<void>
  /** Starts installing tmux with the machine's Homebrew; returns the live status and log. */
  installTmux(id: number): Promise<TmuxInstall>
  installWindowsHelper(id: number): Promise<Enrollment>
  /** The latest tmux installation status and log for a machine, or null if none ran. */
  getTmuxInstall(id: number): Promise<TmuxInstall | null>
  rotateKey(id: number): Promise<Rotation>
  resetKey(id: number): Promise<Enrollment>
  listSessions(id: number): Promise<TmuxSession[]>
  dropFile(id: number, name: string, file: File): Promise<StagedFile>
  /** Starts a detached session running the SSH user's shell, or a profile's program. */
  createSession(id: number, session: NewSession): Promise<TmuxSession>
  /** Ends the session and everything running in it. */
  killSession(id: number, name: string): Promise<void>
  /** Runs an exited agent again, in the same session. */
  restartSession(id: number, name: string): Promise<void>
  setSessionRemoteControl(id: number, name: string, enabled: boolean): Promise<TmuxSession>
  machineUsage(id: number, agent: "agy" | "codex"): Promise<AgentUsage>
  /** The links on the session's screen and in its recent scrollback, latest first. */
  sessionLinks(id: number, name: string): Promise<string[]>
  listProfiles(): Promise<Profile[]>
  getProfile(id: number): Promise<Profile>
  createProfile(input: ProfileInput): Promise<Profile>
  updateProfile(id: number, input: ProfileInput): Promise<Profile>
  /** Built-in profiles cannot be deleted (409 `builtin_profile`). */
  deleteProfile(id: number): Promise<void>
  /** Puts a built-in profile back as lan-c0d3r ships it. */
  resetProfile(id: number): Promise<Profile>
  /** Whether this browser is signed in, and the gateway's clock. */
  authState(): Promise<AuthState>
  /** Spends the setup link's token; this browser gets the secret to enroll. */
  claimSetup(token: string): Promise<TotpEnrollment>
  setupEnrollment(): Promise<TotpEnrollment>
  /** A code from the new secret ends setup; this browser becomes the first device. */
  confirmSetup(code: string, device: string): Promise<Device>
  signIn(code: string, device: string): Promise<Device>
  /** Forgets this device. */
  signOut(): Promise<void>
  listDevices(): Promise<DeviceList>
  /** Needs a code entered now. */
  revokeDevice(id: number, code: string): Promise<void>
  /** A new secret to enroll (needs a code from the current one); the old one works until it is confirmed. */
  startReplace(code: string): Promise<TotpEnrollment>
  replaceEnrollment(): Promise<TotpEnrollment>
  /** A code from the new secret makes it the secret. */
  confirmReplace(code: string): Promise<void>
  /** The tunnel: its settings, key pairs, state and self-check. */
  getTunnel(): Promise<TunnelView>
  /** What an intergate dashboard's `/client.json` says (the gateway asks it). */
  discoverTunnel(dashboard: string): Promise<GateInfo>
  /** A sish server's host key, for the user to compare. */
  scanTunnel(server: string): Promise<ScannedHostKey>
  /** Sets the tunnel up, or changes it; needs a code entered now. */
  saveTunnel(input: TunnelInput, code: string): Promise<TunnelView>
  /** Needs a code entered now. */
  removeTunnel(code: string): Promise<TunnelView>
  /** Changes who gets in through the tunnel; needs a code entered now. */
  setTunnelAccess(mode: TunnelAccess, code: string): Promise<TunnelView>
  /** The passkeys that sign in through the tunnel. */
  tunnelPasskeys(): Promise<TunnelPasskeys>
  /** How long a session lasts unused where the browser cannot bind it. */
  setUnboundMinutes(minutes: number, code: string): Promise<TunnelPasskeys>
  beginTunnelPasskey(code: string): Promise<{ publicKey: PublicKeyCredentialCreationOptionsJSON }>
  finishTunnelPasskey(name: string, credential: ReturnType<PublicKeyCredential["toJSON"]>): Promise<TunnelPasskey>
  removeTunnelPasskey(id: number, code: string): Promise<void>
  beginPasskeySignIn(): Promise<{ publicKey: PublicKeyCredentialRequestOptionsJSON }>
  passkeySignIn(device: string, credential: ReturnType<PublicKeyCredential["toJSON"]>): Promise<Device>
  retryTunnel(): Promise<TunnelView>
  /** Runs the self-check now. */
  checkTunnel(): Promise<TunnelCheck>
  /** A new key pair, to add to the subdomain next to the one in use. */
  newTunnelKey(): Promise<TunnelView>
  /** Reconnects with the new key; 409 `key_refused` if the server does not take it. */
  tryTunnelKey(): Promise<TunnelView>
  discardTunnelKey(): Promise<TunnelView>
  /** Called when a request finds this browser signed out (or lan-c0d3r not set up). */
  onSignedOut(listener: () => void): () => void
  onConnectionChange(listener: (connected: boolean, issue: ConnectionIssue | null) => void): () => void
  connectionLost(): boolean
}

const device = (value: unknown) => {
  if (typeof value !== "object" || value === null) throw new Error("unexpected response from the server: no device")
  return parseDevice((value as { device?: unknown }).device)
}

export function createApi(rawFetch: Fetch = browserFetch, origin = typeof location === "undefined" ? "" : location.origin): Api {
  const listeners = new Set<() => void>()
  const signedOut = () => {
    for (const listener of listeners) listener()
  }
  const connectionListeners = new Set<(connected: boolean, issue: ConnectionIssue | null) => void>()
  let connected = true
  let issue: ConnectionIssue | null = null
  let requestId = 0
  let recoveryAfter = 0
  let lastVerified = 0
  const report = (next: boolean, id: number, failure: ConnectionIssue = "network") => {
    const previousIssue = issue
    const previousConnected = connected
    if (next) {
      // Only a request begun after a detected loss can restore connection.
      if (id <= recoveryAfter) return
      lastVerified = Math.max(lastVerified, id)
      connected = true
      issue = null
    } else {
      // A stale timeout must not override a newer verified gateway response.
      if (id <= lastVerified) return
      recoveryAfter = Math.max(recoveryAfter, connected ? requestId : id)
      connected = false
      // An observed access redirect needs a browser navigation; subsequent
      // network failures must not hide that information before recovery.
      issue = issue === "access" ? issue : failure
    }
    if (previousConnected === connected && previousIssue === issue) return
    for (const listener of connectionListeners) listener(connected, issue)
  }
  let renewal: Promise<boolean> | null = null
  let renewalGeneration = 0
  let renewAfter = 0
  const tryRenew = (url: string | null): Promise<boolean> => {
    if (!url || !intergateRenewURL(url, origin)) return Promise.resolve(false)
    if (renewal) return renewal
    if (Date.now() < renewAfter) return Promise.resolve(false)
    renewal = renewIntergateAccess(rawFetch, url, origin).then(ok => {
      if (ok) renewalGeneration++
      else renewAfter = Date.now() + RENEW_FAILURE_COOLDOWN_MS
      return ok
    }).finally(() => { renewal = null })
    return renewal
  }
  const call = async <T>(method: string, path: string, parse: (value: unknown) => T, body?: unknown) => {
    let id = ++requestId
    const startedGeneration = renewalGeneration
    try {
      let result: T
      try {
        result = await send(rawFetch, method, path, parse, body, signedOut)
      } catch (error) {
        // A cookie may expire while the dashboard remains authenticated.
        // Join one renewal for all concurrent safe reads, then retry each
        // read at most once. Never send a mutation a second time.
        if (!(error instanceof GatewayAccessChallenge) || (method !== "GET" && method !== "HEAD") ||
            !error.renewUrl || !intergateRenewURL(error.renewUrl, origin) ||
            !(startedGeneration !== renewalGeneration || await tryRenew(error.renewUrl))) throw error
        id = ++requestId
        try {
          result = await send(rawFetch, method, path, parse, body, signedOut)
        } catch (retryError) {
          // A browser may reject the renewed cookie. Avoid continuously
          // minting grants when one exchange did not restore API access.
          if (retryError instanceof ApiError && retryError.code === ACCESS_CODE) {
            renewAfter = Date.now() + RENEW_FAILURE_COOLDOWN_MS
          }
          throw retryError
        }
      }
      report(true, id)
      return result
    } catch (error) {
      if (error instanceof ApiError && isConnectionError(error)) report(false, id, error.code === ACCESS_CODE ? "access" : "network")
      // Authentication and application errors still prove the gateway answered,
      // but an unrecognized proxy response does not.
      else if (error instanceof ApiError && error.code !== null) report(true, id)
      throw error
    }
  }
  const machine = (id: number) => `/api/machines/${encodeURIComponent(String(id))}`
  const session = (id: number, name: string) => `${machine(id)}/sessions/${encodeURIComponent(name)}`
  const profile = (id: number) => `/api/profiles/${encodeURIComponent(String(id))}`
  return {
    host: () => call("GET", "/api/host", parseHost),
    updates: () => call("GET", "/api/updates", parseUpdates),
    checkUpdates: () => call("POST", "/api/updates/check", parseUpdates),
    saveUpdates: (prefs) => call("PUT", "/api/updates", parseUpdates, prefs),
    installUpdate: (version, code) => call("POST", "/api/updates/install", nothing, { version, code }),
    health: () => call("GET", "/api/health", parseHealth),
    listMachines: () => call("GET", "/api/machines", parseMachines),
    getMachine: (id) => call("GET", machine(id), parseMachine),
    listIntegrations: () => call("GET","/api/integrations",parseIntegrations),
    startIntegration: input => call("POST","/api/integrations/start",parseIntegrationRedirect,input),
    completeForgejo: (audience,code) => call("POST","/api/integrations/forgejo/complete",parseIntegrationRedirect,{audience,code}),
    finishIntegration: input => call("POST","/api/integrations/finish",parseIntegrationRedirect,input),
    disconnectIntegration: (provider,code) => call("POST",`/api/integrations/${provider}/disconnect`, value => value as IntegrationRedirect, {code}),
    integrationRepositories: provider => call("GET",`/api/integrations/${provider}/repositories`,parseCiRepositories),
    enableCiRunner: (id, input) => call("POST", `${machine(id)}/ci`, parseCiRunner, input),
    disableCiRunner: id => call("POST", `${machine(id)}/ci/disable`, parseCiRunner),
    revokeCiRunner: (id, code) => call("POST", `${machine(id)}/ci/revoke`, parseCiRunner, { code }),
    createMachine: (input) => call("POST", "/api/machines", parseMachine, input),
    updateMachine: (id, input) => call("PUT", machine(id), parseMachine, input),
    deleteMachine: (id, removeLine = false) =>
      call("DELETE", removeLine ? `${machine(id)}?remove_line=true` : machine(id), nothing),
    wakeMachine: (id) => call("POST", `${machine(id)}/wake`, parseWakeReport),
    machineResources: (id) => call("GET", `${machine(id)}/resources`, parseResources),
    checkMachine: (id) => call("POST", `${machine(id)}/check`, parseMachine),
    sleepMachine: (id) => call("POST", `${machine(id)}/sleep`, nothing),
    getSsh: (id) => call("GET", `${machine(id)}/ssh`, parseEnrollment),
    scanHostKey: (id) => call("POST", `${machine(id)}/ssh/scan`, parseEnrollment),
    pinHostKey: (id, fingerprint) =>
      call("POST", `${machine(id)}/ssh/pin`, parseEnrollment, { fingerprint }),
    enrollSsh: (id, input) => call("POST", machine(id) + "/ssh/enroll", parseEnrollment, input),
    detect: (id) => call("POST", `${machine(id)}/ssh/detect`, parseEnrollment),
    getScreenSetupScript: (id) => call("GET", `${machine(id)}/screen/setup-script`, parseScreenSetupScript),
    stageScreenSetupScript: (id) => call("POST", `${machine(id)}/screen/setup-script`, parseScreenSetupScript),
    enableWayvncService: (id) => call("POST", `${machine(id)}/screen/wayvnc-service`, parseWayvncService),
    passkeyStatus: () => call("GET", "/api/passkey", parsePasskeyStatus),
    beginPasskey: (code, provider) => call("POST", "/api/passkey/register", value =>
      value as { publicKey: PublicKeyCredentialCreationOptionsJSON }, { code, ...(provider ? { provider } : {}) }),
    finishPasskey: credential => call("POST", "/api/passkey/register/finish", nothing, credential),
    beginRemoval: code => call("POST", "/api/passkey/remove", value =>
      value as { publicKey: PublicKeyCredentialRequestOptionsJSON }, { code }),
    finishRemoval: credential => call("POST", "/api/passkey/remove/finish", nothing, credential),
    installTmux: (id) => call("POST", `${machine(id)}/ssh/install-tmux`, parseTmuxInstall),
    installWindowsHelper: (id) => call("POST", `${machine(id)}/ssh/install-windows-helper`, parseEnrollment),
    getTmuxInstall: (id) => call("GET", `${machine(id)}/ssh/install-tmux`, parseOptionalTmuxInstall),
    rotateKey: (id) => call("POST", `${machine(id)}/ssh/rotate`, parseRotation),
    resetKey: (id) => call("POST", `${machine(id)}/ssh/reset`, parseEnrollment),
    files: (id, input) => call("POST", `${machine(id)}/files`, parseFiles, input),
    listSessions: (id) => call("GET", `${machine(id)}/sessions`, parseSessions),
    dropFile: (id, name, file) =>
      call("POST", `${session(id, name)}/drop`, parseStagedFile, file)
        .then(result => {
          if (result.size !== file.size) fail("the staged file size does not match")
          return result
        }),
    createSession: (id, { name, profile = null, folder = null, remote_control, resume }) =>
      call(
        "POST",
        `${machine(id)}/sessions`,
        parseSession,
        {
          name,
          profile,
          folder,
          ...(remote_control === undefined ? {} : { remote_control }),
          ...(resume ? { resume } : {}),
        },
      ),
    killSession: (id, name) => call("DELETE", session(id, name), nothing),
    restartSession: (id, name) => call("POST", `${session(id, name)}/restart`, nothing),
    setSessionRemoteControl: (id, name, enabled) =>
      call("POST", `${session(id, name)}/remote-control`, parseSession, { enabled }),
    machineUsage: (id, agent) => call("GET", `${machine(id)}/usage${agent === "codex" ? "/codex" : ""}`, parseUsage),
    sessionLinks: (id, name) => call("GET", `${session(id, name)}/links`, parseLinks),
    listProfiles: () => call("GET", "/api/profiles", parseProfiles),
    getProfile: (id) => call("GET", profile(id), parseProfile),
    createProfile: (input) => call("POST", "/api/profiles", parseProfile, input),
    updateProfile: (id, input) => call("PUT", profile(id), parseProfile, input),
    deleteProfile: (id) => call("DELETE", profile(id), nothing),
    resetProfile: (id) => call("POST", `${profile(id)}/reset`, parseProfile),
    authState: () => call("GET", "/api/auth", parseAuthState),
    claimSetup: (token) => call("POST", "/api/auth/setup/claim", parseTotpEnrollment, { token }),
    setupEnrollment: () => call("GET", "/api/auth/setup", parseTotpEnrollment),
    confirmSetup: (code, name) => call("POST", "/api/auth/setup/confirm", device, { code, device: name }),
    beginPasskeySignIn: () => call("POST", "/api/auth/passkey/options", value =>
      value as { publicKey: PublicKeyCredentialRequestOptionsJSON }),
    passkeySignIn: (name, credential) => call("POST", "/api/auth/passkey/sign-in", device, { device: name, credential }),
    signIn: (code, name) => call("POST", "/api/auth/sign-in", device, { code, device: name }),
    signOut: () => call("POST", "/api/auth/sign-out", nothing),
    listDevices: () => call("GET", "/api/devices", parseDeviceList),
    revokeDevice: (id, code) =>
      call("POST", `/api/devices/${encodeURIComponent(String(id))}/revoke`, nothing, { code }),
    startReplace: (code) => call("POST", "/api/totp/replace", parseTotpEnrollment, { code }),
    replaceEnrollment: () => call("GET", "/api/totp/replace", parseTotpEnrollment),
    confirmReplace: (code) => call("POST", "/api/totp/replace/confirm", nothing, { code }),
    getTunnel: () => call("GET", "/api/tunnel", parseTunnelView),
    discoverTunnel: (dashboard) => call("POST", "/api/tunnel/discover", parseGateInfo, { dashboard }),
    scanTunnel: (server) => call("POST", "/api/tunnel/scan", parseScan, { server }),
    saveTunnel: (input, code) => call("PUT", "/api/tunnel", parseTunnelView, { ...input, code }),
    removeTunnel: (code) => call("DELETE", "/api/tunnel", parseTunnelView, { code }),
    setTunnelAccess: (mode, code) => call("POST", "/api/tunnel/access", parseTunnelView, { mode, code }),
    tunnelPasskeys: () => call("GET", "/api/tunnel/passkeys", parseTunnelPasskeys),
    setUnboundMinutes: (minutes, code) =>
      call("POST", "/api/tunnel/passkeys/session", parseTunnelPasskeys, { minutes, code }),
    beginTunnelPasskey: (code) => call("POST", "/api/tunnel/passkeys/register", value =>
      value as { publicKey: PublicKeyCredentialCreationOptionsJSON }, { code }),
    finishTunnelPasskey: (name, credential) =>
      call("POST", "/api/tunnel/passkeys/register/finish", parseTunnelPasskey, { name, credential }),
    removeTunnelPasskey: (id, code) => call("POST", `/api/tunnel/passkeys/${id}/remove`, nothing, { code }),
    retryTunnel: () => call("POST", "/api/tunnel/retry", parseTunnelView),
    checkTunnel: () => call("POST", "/api/tunnel/check", parseCheck),
    newTunnelKey: () => call("POST", "/api/tunnel/key/next", parseTunnelView),
    tryTunnelKey: () => call("POST", "/api/tunnel/key/next/try", parseTunnelView),
    discardTunnelKey: () => call("DELETE", "/api/tunnel/key/next", parseTunnelView),
    onConnectionChange: (listener) => {
      connectionListeners.add(listener)
      return () => { connectionListeners.delete(listener) }
    },
    connectionLost: () => !connected,
    onSignedOut: (listener) => {
      listeners.add(listener)
      return () => listeners.delete(listener)
    },
  }
}

/** Reads `GET /api/health`. */
export function fetchHealth(fetchFn: Fetch = browserFetch): Promise<Health> {
  return createApi(fetchFn).health()
}
