// Signing in: the server's access state, devices, and the helpers the setup,
// sign-in and devices pages share.

export type AuthStateName = "setup" | "sign_in" | "signed_in" | "open"
export type Via = "lan" | "tunnel"

/** A signed-in browser. Times are Unix seconds. */
export interface Device {
  id: number
  name: string
  via: Via
  created_at: number
  last_seen_at: number
  /** It signed in through the tunnel with a passkey. */
  passkey: boolean
  /** Its session is bound to a key that cannot leave the device (DBSC). Only the device list says so. */
  bound: boolean
}

/** `GET /api/auth`. */
export interface AuthState {
  state: AuthStateName
  /** The gateway's clock, which NTP may not have set yet (it has no RTC). */
  server_time: number
  via: Via
  totp_required: boolean
  device: Device | null
  /** This browser opened the setup link and has a secret to enroll. */
  enrolling: boolean
  locked_until: number | null
  /** A passkey signs in at this address. */
  passkey: boolean
  /** A code signs in here: not where only passkeys do. */
  code: boolean
}

/** A secret to add to an authenticator app. */
export interface TotpEnrollment {
  /** Base32, as authenticator apps take it typed in. */
  secret: string
  /** `otpauth://totp/…`: what the QR code holds. */
  uri: string
  issuer: string
  digits: number
  period: number
  /** Confirm it before then, or start again. */
  expires_at: number
}

export interface DeviceList {
  devices: Device[]
  /** This browser's device. */
  current: number | null
}

export const SETUP_QR = "/api/auth/setup/qr.svg"
export const REPLACE_QR = "/api/totp/replace/qr.svg"

type Json = Record<string, unknown>

const isObject = (value: unknown): value is Json =>
  typeof value === "object" && value !== null && !Array.isArray(value)

function fail(what: string): never {
  throw new Error(`unexpected response from the server: ${what}`)
}

function get<T>(object: Json, name: string, check: (value: unknown) => value is T, what: string): T {
  const value = object[name]
  if (!check(value)) fail(`${name} is not ${what}`)
  return value
}

const isString = (value: unknown): value is string => typeof value === "string"
const isNumber = (value: unknown): value is number => typeof value === "number"
const isBoolean = (value: unknown): value is boolean => typeof value === "boolean"
const isNumberOrNull = (value: unknown): value is number | null => value === null || isNumber(value)
const isVia = (value: unknown): value is Via => value === "lan" || value === "tunnel"
const STATES: readonly string[] = ["setup", "sign_in", "signed_in", "open"]
const isStateName = (value: unknown): value is AuthStateName => isString(value) && STATES.includes(value)

export function parseDevice(value: unknown): Device {
  if (!isObject(value)) fail("a device is not an object")
  return {
    id: get(value, "id", isNumber, "a number"),
    name: get(value, "name", isString, "a string"),
    via: get(value, "via", isVia, "lan or tunnel"),
    created_at: get(value, "created_at", isNumber, "a number"),
    last_seen_at: get(value, "last_seen_at", isNumber, "a number"),
    passkey: get(value, "passkey", isBoolean, "a boolean"),
    bound: get(value, "bound", isBoolean, "a boolean"),
  }
}

export function parseAuthState(value: unknown): AuthState {
  if (!isObject(value)) fail("the access state is not an object")
  return {
    state: get(value, "state", isStateName, "a known state"),
    server_time: get(value, "server_time", isNumber, "a number"),
    via: get(value, "via", isVia, "lan or tunnel"),
    totp_required: get(value, "totp_required", isBoolean, "a boolean"),
    device: value.device === null ? null : parseDevice(value.device),
    enrolling: get(value, "enrolling", isBoolean, "a boolean"),
    locked_until: get(value, "locked_until", isNumberOrNull, "a number or null"),
    passkey: get(value, "passkey", isBoolean, "a boolean"),
    code: get(value, "code", isBoolean, "a boolean"),
  }
}

export function parseEnrollment(value: unknown): TotpEnrollment {
  if (!isObject(value)) fail("the enrollment is not an object")
  const uri = get(value, "uri", isString, "a string")
  if (!uri.startsWith("otpauth://totp/")) fail("uri is not an otpauth URI")
  return {
    secret: get(value, "secret", isString, "a string"),
    uri,
    issuer: get(value, "issuer", isString, "a string"),
    digits: get(value, "digits", isNumber, "a number"),
    period: get(value, "period", isNumber, "a number"),
    expires_at: get(value, "expires_at", isNumber, "a number"),
  }
}

export function parseDeviceList(value: unknown): DeviceList {
  if (!isObject(value)) fail("the device list is not an object")
  const devices = value.devices
  if (!Array.isArray(devices)) fail("devices is not a list")
  return {
    devices: devices.map(parseDevice),
    current: get(value, "current", isNumberOrNull, "a number or null"),
  }
}

const SETUP_HASH = /^#\/setup\/([0-9a-fA-F]{64})$/

/** The token in a setup link's address (`#/setup/<token>`), if that is one. */
export function setupToken(hash: string): string | null {
  return SETUP_HASH.exec(hash)?.[1] ?? null
}

/** A setup link's address, of any token: it is taken out of the address bar. */
export function isSetupHash(hash: string): boolean {
  return hash.startsWith("#/setup/")
}

/** A code as typed: spaces and dashes dropped. `null` unless six digits. */
export function normalizeCode(text: string): string | null {
  const code = text.replace(/[\s-]/g, "")
  return /^\d{6}$/.test(code) ? code : null
}

/** A base32 secret in groups of four, easier to type. */
export function groupSecret(secret: string): string {
  return secret.replace(/(.{4})(?=.)/g, "$1 ")
}

/** How far the gateway's clock is from this device's, in seconds (+: ahead). */
export function clockSkew(serverTime: number, nowMs: number): number {
  return Math.round(serverTime - nowMs / 1000)
}

/** Codes still match within one 30-second step; past that they do not. */
export const SKEW_LIMIT = 30

/** A warning when the clocks are too far apart for codes to match. */
export function clockWarning(skew: number): string | null {
  if (Math.abs(skew) <= SKEW_LIMIT) return null
  const ahead = skew > 0 ? "ahead of" : "behind"
  return (
    `The gateway's clock is ${span(Math.abs(skew))} ${ahead} this device's, so codes will not ` +
    "match. It has no battery-backed clock: it may not have reached a time server yet."
  )
}

/** `45 s`, `3 min`, `2 h 5 min`, `3 days`, with no line break inside. */
export function span(seconds: number): string {
  const s = Math.max(0, Math.round(seconds))
  const unit = (count: number, name: string) => `${count}\u00a0${name}`
  if (s < 60) return unit(s, "s")
  const minutes = Math.round(s / 60)
  if (minutes < 60) return unit(minutes, "min")
  const hours = Math.floor(minutes / 60)
  if (hours < 48) return minutes % 60 ? `${unit(hours, "h")}\u00a0${unit(minutes % 60, "min")}` : unit(hours, "h")
  return unit(Math.round(hours / 24), "days")
}

/** While codes are locked out: when they are checked again. */
export function lockoutText(lockedUntil: number | null, serverNow: number): string | null {
  if (lockedUntil === null || lockedUntil <= serverNow) return null
  return `Too many wrong codes. Codes are checked again in ${span(lockedUntil - serverNow)}.`
}

/** A name for this browser in the device list, from its user agent. */
export function deviceName(userAgent: string): string {
  const browser = /Edg\//.test(userAgent)
    ? "Edge"
    : /Firefox\/|FxiOS\//.test(userAgent)
      ? "Firefox"
      : /Chrome\/|CriOS\//.test(userAgent)
        ? "Chrome"
        : /Safari\//.test(userAgent)
          ? "Safari"
          : "Browser"
  const system = /iPhone/.test(userAgent)
    ? "iPhone"
    : /iPad/.test(userAgent)
      ? "iPad"
      : /Android/.test(userAgent)
        ? "Android"
        : /Mac OS X|Macintosh/.test(userAgent)
          ? "Mac"
          : /Windows/.test(userAgent)
            ? "Windows"
            : /Linux|X11/.test(userAgent)
              ? "Linux"
              : ""
  return system ? `${browser} on ${system}` : browser
}

/** A date and time, in this browser's locale. */
export function when(unix: number): string {
  return new Date(unix * 1000).toLocaleString(undefined, {
    dateStyle: "medium",
    timeStyle: "short",
  })
}

export type Binding = "bound" | "unbound" | "code"

/**
 * How this browser's session is held: bound to the device (DBSC), signed in with
 * a passkey but not bound, or with a code, which never binds. `null` if this
 * browser has no session of its own.
 */
export function currentBinding(list: DeviceList): Binding | null {
  const device = list.devices.find((device) => device.id === list.current)
  if (!device) return null
  if (device.bound) return "bound"
  return device.passkey ? "unbound" : "code"
}

export function viaLabel(via: Via): string {
  return via === "lan" ? "on the LAN" : "through the tunnel"
}
