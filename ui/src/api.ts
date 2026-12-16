// Client for the lan-coders HTTP API. Responses are checked, not trusted:
// a shape the UI does not expect fails loudly here instead of rendering
// half a page.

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
  created_at: number
  updated_at: number
  status: MachineStatus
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
}

export interface WakeReport {
  sent_to: string[]
  failed: { target: string; error: string }[]
}

/** An error the server reported, with the input field at fault if any. */
export class ApiError extends Error {
  readonly status: number
  readonly field: string | null

  constructor(status: number, message: string, field: string | null = null) {
    super(message)
    this.name = "ApiError"
    this.status = status
    this.field = field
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

/** Checks the shape of a health response. */
export function parseHealth(value: unknown): Health {
  if (!isObject(value)) fail("health is not a JSON object")
  const { status, version } = value
  if (typeof status !== "string" || typeof version !== "string") {
    fail("health has no status or version")
  }
  return { status, version }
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
    created_at: field(value, "created_at", isNumber, "a number"),
    updated_at: field(value, "updated_at", isNumber, "a number"),
    status: parseStatus(value.status),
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

/** Turns an error response into an `ApiError`. */
export function errorFrom(status: number, body: unknown): ApiError {
  if (isObject(body) && typeof body.error === "string") {
    return new ApiError(status, body.error, typeof body.field === "string" ? body.field : null)
  }
  return new ApiError(status, `the server answered HTTP ${status}`)
}

async function send<T>(
  fetchFn: Fetch,
  method: string,
  path: string,
  parse: (value: unknown) => T,
  body?: unknown,
): Promise<T> {
  const headers: Record<string, string> = { accept: "application/json" }
  const init: RequestInit = { method, headers }
  if (body !== undefined) {
    headers["content-type"] = "application/json"
    init.body = JSON.stringify(body)
  }
  let response: Response
  try {
    response = await fetchFn(path, init)
  } catch {
    throw new ApiError(0, "the server is unreachable")
  }
  const text = await response.text()
  let payload: unknown = null
  if (text) {
    try {
      payload = JSON.parse(text)
    } catch {
      payload = null
    }
  }
  if (!response.ok) throw errorFrom(response.status, payload)
  return parse(payload)
}

const nothing = (): void => undefined

export interface Api {
  health(): Promise<Health>
  listMachines(): Promise<Machine[]>
  getMachine(id: number): Promise<Machine>
  createMachine(input: MachineInput): Promise<Machine>
  updateMachine(id: number, input: MachineInput): Promise<Machine>
  deleteMachine(id: number): Promise<void>
  wakeMachine(id: number): Promise<WakeReport>
  checkMachine(id: number): Promise<Machine>
}

export function createApi(fetchFn: Fetch = browserFetch): Api {
  const machine = (id: number) => `/api/machines/${encodeURIComponent(String(id))}`
  return {
    health: () => send(fetchFn, "GET", "/api/health", parseHealth),
    listMachines: () => send(fetchFn, "GET", "/api/machines", parseMachines),
    getMachine: (id) => send(fetchFn, "GET", machine(id), parseMachine),
    createMachine: (input) => send(fetchFn, "POST", "/api/machines", parseMachine, input),
    updateMachine: (id, input) => send(fetchFn, "PUT", machine(id), parseMachine, input),
    deleteMachine: (id) => send(fetchFn, "DELETE", machine(id), nothing),
    wakeMachine: (id) => send(fetchFn, "POST", `${machine(id)}/wake`, parseWakeReport),
    checkMachine: (id) => send(fetchFn, "POST", `${machine(id)}/check`, parseMachine),
  }
}

/** Reads `GET /api/health`. */
export function fetchHealth(fetchFn: Fetch = browserFetch): Promise<Health> {
  return createApi(fetchFn).health()
}
