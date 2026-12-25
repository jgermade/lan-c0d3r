// The tunnel page's data: what `/api/tunnel` sends, checked, and the words
// for its states. No DOM here.

import type { Via } from "./auth"

export type TunnelKind = "intergate" | "sish"

export interface TunnelSettings {
  kind: TunnelKind
  /** intergate only: its dashboard, as an origin. */
  dashboard: string | null
  /** The SSH endpoint, `host:port`. */
  server: string
  /** The pinned host key, `SHA256:…`. */
  host_key: string
  domain: string
  subdomain: string
  /** `https://<subdomain>.<domain>`. */
  url: string
  updated_at: number
}

export interface TunnelKey {
  /** An `authorized_keys`-style line: what the server takes. */
  public: string
  fingerprint: string
  created_at: number
  /** When a server last accepted it; `null` until then. */
  verified_at: number | null
}

export type TunnelState =
  | { state: "off" | "connecting" | "connected" | "key_refused" | "forward_refused" }
  | { state: "host_key_changed"; offered: string }
  | { state: "unreachable" | "failed"; error: string }

export type TunnelStatus = TunnelState & {
  since: number
  /** When the next attempt is due, while it waits. */
  retry_at: number | null
}

export type CheckResult =
  | { result: "not_checked" | "exposed" }
  | { result: "not_reached"; status: number }
  | { result: "failed"; error: string }

export type TunnelCheck = CheckResult & { at: number | null }

/** `totp`: codes and passkeys. `passkey`: only passkeys. `off`: whoever the server lets through. */
export type TunnelAccess = "totp" | "passkey" | "off"

/** A passkey that signs in through the tunnel. Times are Unix seconds. */
export interface TunnelPasskey {
  id: number
  name: string
  created_at: number
  /** `null` until it signs in for the first time. */
  last_used_at: number | null
}

export interface TunnelPasskeys {
  /** The tunnel's address, where they work; `null` without a tunnel. */
  origin: string | null
  passkeys: TunnelPasskey[]
  /** This page is at that address, so it can register one. */
  can_register: boolean
  /** How long a session lasts unused if the browser cannot bind it to the device. */
  unbound_minutes: number
  unbound_choices: number[]
}

/** `GET /api/tunnel`, and what every change answers with. */
export interface TunnelView {
  settings: TunnelSettings | null
  key: TunnelKey
  next_key: TunnelKey | null
  status: TunnelStatus
  check: TunnelCheck
  /** Who gets in through the tunnel. */
  access: TunnelAccess
  /** `passkey` was on at another address, so codes sign in again. */
  passkey_lapsed: boolean
  /** A passkey has signed in at this address: `passkey` can be turned on. */
  passkey_ready: boolean
  /** How this browser reached lan-c0d3r. */
  via: Via
}

/** What an intergate dashboard's `/client.json` says. */
export interface GateInfo {
  dashboard: string
  server: string
  host_key: string
  domain: string
  version: string
}

/** A sish server's host key, for the user to compare. */
export interface ScannedHostKey {
  server: string
  host_key: string
  algorithm: string
}

/** What `PUT /api/tunnel` takes, besides the code. */
export type TunnelInput =
  | { kind: "intergate"; dashboard: string; subdomain: string }
  | { kind: "sish"; server: string; domain: string; host_key: string; subdomain: string }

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
const isStringOrNull = (value: unknown): value is string | null => value === null || isString(value)
const isKind = (value: unknown): value is TunnelKind => value === "intergate" || value === "sish"
const isVia = (value: unknown): value is Via => value === "lan" || value === "tunnel"
const isAccess = (value: unknown): value is TunnelAccess => value === "totp" || value === "passkey" || value === "off"
const isHttpsUrl = (value: unknown): value is string => isString(value) && value.startsWith("https://")

export function parseSettings(value: unknown): TunnelSettings {
  if (!isObject(value)) fail("the tunnel settings are not an object")
  return {
    kind: get(value, "kind", isKind, "intergate or sish"),
    dashboard: get(value, "dashboard", isStringOrNull, "a string or null"),
    server: get(value, "server", isString, "a string"),
    host_key: get(value, "host_key", isString, "a string"),
    domain: get(value, "domain", isString, "a string"),
    subdomain: get(value, "subdomain", isString, "a string"),
    // It becomes a link: only an https one.
    url: get(value, "url", isHttpsUrl, "an https address"),
    updated_at: get(value, "updated_at", isNumber, "a number"),
  }
}

export function parseKey(value: unknown): TunnelKey {
  if (!isObject(value)) fail("the tunnel key is not an object")
  return {
    public: get(value, "public", isString, "a string"),
    fingerprint: get(value, "fingerprint", isString, "a string"),
    created_at: get(value, "created_at", isNumber, "a number"),
    verified_at: get(value, "verified_at", isNumberOrNull, "a number or null"),
  }
}

const PLAIN_STATES: readonly string[] = ["off", "connecting", "connected", "key_refused", "forward_refused"]

export function parseStatus(value: unknown): TunnelStatus {
  if (!isObject(value)) fail("the tunnel status is not an object")
  const since = get(value, "since", isNumber, "a number")
  const retry_at = get(value, "retry_at", isNumberOrNull, "a number or null")
  const state = get(value, "state", isString, "a string")
  if (PLAIN_STATES.includes(state)) {
    return { state: state as "off", since, retry_at }
  }
  if (state === "host_key_changed") {
    return { state, offered: get(value, "offered", isString, "a string"), since, retry_at }
  }
  if (state === "unreachable" || state === "failed") {
    return { state, error: get(value, "error", isString, "a string"), since, retry_at }
  }
  fail(`state ${state} is not known`)
}

export function parseCheck(value: unknown): TunnelCheck {
  if (!isObject(value)) fail("the self-check is not an object")
  const at = get(value, "at", isNumberOrNull, "a number or null")
  const result = get(value, "result", isString, "a string")
  if (result === "not_checked" || result === "exposed") return { result, at }
  if (result === "not_reached") return { result, status: get(value, "status", isNumber, "a number"), at }
  if (result === "failed") return { result, error: get(value, "error", isString, "a string"), at }
  fail(`result ${result} is not known`)
}

export function parseTunnelView(value: unknown): TunnelView {
  if (!isObject(value)) fail("the tunnel is not an object")
  return {
    settings: value.settings === null ? null : parseSettings(value.settings),
    key: parseKey(value.key),
    next_key: value.next_key === null ? null : parseKey(value.next_key),
    status: parseStatus(value.status),
    check: parseCheck(value.check),
    access: get(value, "access", isAccess, "a known mode"),
    passkey_lapsed: get(value, "passkey_lapsed", isBoolean, "a boolean"),
    passkey_ready: get(value, "passkey_ready", isBoolean, "a boolean"),
    via: get(value, "via", isVia, "lan or tunnel"),
  }
}

export function parseTunnelPasskey(value: unknown): TunnelPasskey {
  if (!isObject(value)) fail("a passkey is not an object")
  return {
    id: get(value, "id", isNumber, "a number"),
    name: get(value, "name", isString, "a string"),
    created_at: get(value, "created_at", isNumber, "a number"),
    last_used_at: get(value, "last_used_at", isNumberOrNull, "a number or null"),
  }
}

export function parseTunnelPasskeys(value: unknown): TunnelPasskeys {
  if (!isObject(value)) fail("the passkeys are not an object")
  if (!Array.isArray(value.passkeys)) fail("passkeys is not a list")
  const origin = value.origin
  if (origin !== null && !isHttpsUrl(origin)) fail("origin is not an https address")
  return {
    origin,
    passkeys: value.passkeys.map(parseTunnelPasskey),
    can_register: get(value, "can_register", isBoolean, "a boolean"),
    unbound_minutes: get(value, "unbound_minutes", isNumber, "a number"),
    unbound_choices: get(value, "unbound_choices", isNumbers, "a list of numbers"),
  }
}

const isNumbers = (value: unknown): value is number[] => Array.isArray(value) && value.every(isNumber)

/** "10 minutes", "1 hour", "12 hours". */
export function lifetimeText(minutes: number): string {
  const [count, unit] = minutes % 60 === 0 ? [minutes / 60, "hour"] : [minutes, "minute"]
  return `${count} ${unit}${count === 1 ? "" : "s"}`
}

export function parseGateInfo(value: unknown): GateInfo {
  if (!isObject(value)) fail("the dashboard's answer is not an object")
  return {
    dashboard: get(value, "dashboard", isHttpsUrl, "an https address"),
    server: get(value, "server", isString, "a string"),
    host_key: get(value, "host_key", isString, "a string"),
    domain: get(value, "domain", isString, "a string"),
    version: get(value, "version", isString, "a string"),
  }
}

export function parseScan(value: unknown): ScannedHostKey {
  if (!isObject(value)) fail("the host key is not an object")
  return {
    server: get(value, "server", isString, "a string"),
    host_key: get(value, "host_key", isString, "a string"),
    algorithm: get(value, "algorithm", isString, "a string"),
  }
}

/** The dot next to the tunnel's state. */
export type Tone = "ok" | "busy" | "bad" | "idle"

export interface StateText {
  tone: Tone
  title: string
  /** What to do about it, if anything. */
  detail: string
}

/** Seconds until `at`, in words; "now" once it has passed. */
export function untilText(at: number, now: number): string {
  const seconds = Math.max(0, Math.round(at - now))
  if (seconds === 0) return "now"
  if (seconds < 60) return `in ${seconds}\u00a0s`
  return `in ${Math.round(seconds / 60)}\u00a0min`
}

/** The connection's state in words, for `settings` (null when off). */
export function stateText(status: TunnelStatus, settings: TunnelSettings | null, now: number): StateText {
  const retry = status.retry_at === null ? "" : ` Next try ${untilText(status.retry_at, now)}.`
  const where = settings ? settings.server : "the server"
  switch (status.state) {
    case "off":
      return { tone: "idle", title: "Not set up", detail: "" }
    case "connecting":
      return { tone: "busy", title: "Connecting…", detail: "" }
    case "connected":
      return { tone: "ok", title: "Connected", detail: "" }
    case "key_refused":
      return {
        tone: "bad",
        title: "The server refused the key",
        detail: `${addKeyHint(settings)} Then retry.${retry}`,
      }
    case "forward_refused":
      return {
        tone: "bad",
        title: `The server did not give the subdomain ${settings?.subdomain ?? ""}`.trim(),
        detail: `It accepted the key, but not for this subdomain: check the name, and that the key was added to that subdomain.${retry}`,
      }
    case "host_key_changed":
      return {
        tone: "bad",
        title: "The server shows a different host key",
        detail:
          "lan-c0d3r will not connect until the tunnel is set up again. That happens when the server is " +
          "rebuilt, but also when something else answers in its place.",
      }
    case "unreachable":
      return { tone: "bad", title: `Cannot reach ${where}`, detail: `${status.error}.${retry}` }
    case "failed":
      return { tone: "bad", title: "The connection failed", detail: `${status.error}.${retry}` }
  }
}

/** Where to add the tunnel's key. */
export function addKeyHint(settings: TunnelSettings | null): string {
  if (settings?.kind === "intergate" && settings.dashboard) {
    return `Add the key below to the subdomain ${settings.subdomain} in the dashboard (${settings.dashboard}).`
  }
  if (settings?.kind === "sish") return "Give the key below to the server's operator, to allow it."
  return "Add the key below to the subdomain on the tunnel server."
}

export interface CheckText {
  tone: Tone
  text: string
}

/** The self-check's result, in words. */
export function checkText(check: TunnelCheck, access: TunnelAccess = "off"): CheckText {
  switch (check.result) {
    case "not_checked":
      return { tone: "idle", text: "Not checked yet." }
    case "exposed":
      return {
        tone: "bad",
        text: "A request without a sign-in got in: anyone with the address does.",
      }
    case "not_reached":
      if (access === "passkey") return { tone: "ok", text: `A request without a passkey was refused (HTTP ${check.status}).` }
      return {
        tone: "ok",
        text: `A request without a sign-in did not reach lan-c0d3r: the tunnel server answered it (HTTP ${check.status}).`,
      }
    case "failed":
      return { tone: "busy", text: `The check failed, so nothing is known: ${check.error}.` }
  }
}

/** Whether to warn on every page: the tunnel lets anyone in. */
export function isExposed(view: TunnelView | null): boolean {
  return view !== null && view.access !== "totp" && view.check.result === "exposed"
}

/** `https://<subdomain>.<domain>`, as the form would make it; "" until both are there. */
export function previewUrl(subdomain: string, domain: string): string {
  const name = subdomain.trim().toLowerCase()
  const zone = domain.trim().toLowerCase()
  return name && zone ? `https://${name}.${zone}` : ""
}
