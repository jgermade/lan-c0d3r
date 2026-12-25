// The browser side of a terminal: the WebSocket protocol of
// `/api/machines/{id}/sessions/{name}/attach`, and reconnecting when the
// connection drops. No DOM and no xterm.js here, so it can be tested alone.
//
// Binary messages carry the terminal's bytes both ways. Text messages are
// JSON: `resize` and `history` from here; `ready`, `history`, `exit` and
// `error` from the server.

import type { Machine, MachineStatus } from "./api"
import { parseHistory, type HistoryAnswer, type HistoryRequest } from "./history"
import { wakeBlocker } from "./machines"

export type ServerMessage =
  | { type: "passkey"; publicKey: PublicKeyCredentialRequestOptionsJSON }
  | { type: "ready" }
  /** `ended`: the session is gone; otherwise it was only detached. */
  | { type: "exit"; ended: boolean; status: number | null }
  | { type: "error"; code: string | null; error: string }
  /** Rows of the session's history, or why there are none. */
  | { type: "history"; id: number; answer: HistoryAnswer | null; error: string }

/** Reads a text message from the server; anything else is `null`. */
export function parseServerMessage(text: string): ServerMessage | null {
  let value: unknown
  try {
    value = JSON.parse(text)
  } catch {
    return null
  }
  if (typeof value !== "object" || value === null) return null
  const message = value as Record<string, unknown>
  switch (message.type) {
    case "passkey":
      if (!message.publicKey || typeof message.publicKey !== "object") return null
      return { type: "passkey", publicKey: message.publicKey as PublicKeyCredentialRequestOptionsJSON }
    case "ready":
      return { type: "ready" }
    case "exit":
      if (typeof message.ended !== "boolean") return null
      return {
        type: "exit",
        ended: message.ended,
        status: typeof message.status === "number" ? message.status : null,
      }
    case "error":
      if (typeof message.error !== "string") return null
      return {
        type: "error",
        code: typeof message.code === "string" ? message.code : null,
        error: message.error,
      }
    case "history":
      if (typeof message.id !== "number") return null
      return {
        type: "history",
        id: message.id,
        answer: parseHistory(message),
        error: typeof message.error === "string" ? message.error : "an answer that makes no sense",
      }
    default:
      return null
  }
}

export function resizeMessage(cols: number, rows: number): string {
  return JSON.stringify({ type: "resize", cols, rows })
}

/** The server takes messages up to 1 MiB: a big paste goes in pieces. */
export const INPUT_CHUNK = 64 * 1024

/** Encodes input as UTF-8, in pieces of at most `INPUT_CHUNK` bytes. */
export function inputChunks(data: string | Uint8Array): Uint8Array[] {
  const bytes = typeof data === "string" ? new TextEncoder().encode(data) : data
  const chunks: Uint8Array[] = []
  for (let start = 0; start < bytes.length; start += INPUT_CHUNK) {
    chunks.push(bytes.subarray(start, start + INPUT_CHUNK))
  }
  return chunks
}

/**
 * xterm.js gives some input (old mouse reports) as a "binary string": one
 * character per byte. This turns it into those bytes.
 */
export function binaryStringBytes(data: string): Uint8Array {
  const bytes = new Uint8Array(data.length)
  for (let i = 0; i < data.length; i++) bytes[i] = data.charCodeAt(i) & 0xff
  return bytes
}

export type TerminalState =
  | { kind: "connecting"; attempt: number }
  | { kind: "open" }
  /** Waiting `seconds` before try number `attempt`. */
  | { kind: "waiting"; attempt: number; seconds: number; reason: string; code?: string }
  | { kind: "detached" }
  | { kind: "ended" }
  | { kind: "failed"; message: string; code: string | null }

/** Errors worth trying again after a while: the machine may come back. */
const RETRYABLE = new Set(["unreachable", "unresolved", "timeout", "ssh"])

/** An SSH reachability failure can arrive before the next machine poll. */
export function canWakeTerminal(machine: Machine | null, state: TerminalState): boolean {
  if (!machine || wakeBlocker(machine)) return false
  if (state.kind === "failed" && state.code && !RETRYABLE.has(state.code)) return false
  if (state.kind !== "waiting" && state.kind !== "failed" && state.kind !== "connecting") return false
  return machine.status.waking || machine.status.state === "offline" ||
    (state.kind !== "connecting" && state.code === "unreachable" && machine.status.state !== "no_ssh")
}

/** Tries in a row before giving up and waiting for the person. */
export const MAX_ATTEMPTS = 8

/** Seconds to wait before try number `attempt` (counted since the last success): 1, 2, 4, … up to 30. */
export function retryDelay(attempt: number): number {
  return Math.min(30, 2 ** Math.max(0, attempt - 1))
}

/** The part of `WebSocket` used here. */
export interface SocketLike {
  binaryType: string
  readonly readyState: number
  send(data: string | Uint8Array): void
  close(code?: number, reason?: string): void
  onopen: ((event: unknown) => void) | null
  onmessage: ((event: { data: unknown }) => void) | null
  onclose: ((event: { code: number }) => void) | null
  onerror: ((event: unknown) => void) | null
}

export interface ConnectionOptions {
  reconnect?: boolean
  verify?(options: PublicKeyCredentialRequestOptionsJSON, signal: AbortSignal): Promise<unknown>
  /** The address to attach with, for the terminal's size at that moment. */
  url(cols: number, rows: number): string
  onOutput(data: Uint8Array): void
  onState(state: TerminalState): void
  /** For tests: makes the socket. */
  openSocket?(url: string): SocketLike
  setTimer?(run: () => void, ms: number): unknown
  clearTimer?(timer: unknown): void
}

const OPEN = 1

/** Longer than the gateway waits for the machine. */
const HISTORY_TIMEOUT = 30_000

/** A question about the history that no longer matters: the connection went. */
export class HistoryInterrupted extends Error {}

/**
 * One terminal's connection. Reconnects on its own when the connection drops
 * or the machine is briefly unreachable; stops when the session is detached,
 * ended, or refuses, until `retry()`.
 */
export class TerminalConnection {
  private readonly options: ConnectionOptions
  private socket: SocketLike | null = null
  private timer: unknown = null
  private attempt = 0
  private cols = 80
  private rows = 24
  private ready = false
  private verification?: AbortController
  /** Set by a message that says how this socket ends. */
  private outcome: TerminalState | null = null
  /** A retryable error the server sent before closing. */
  private lastError: { reason: string; code: string } | null = null
  private wasUnavailable = false
  private closed = false
  private asked = 0
  private asking: { id: number; timer: unknown; resolve(answer: HistoryAnswer): void; reject(error: Error): void } | null = null
  private state: TerminalState = { kind: "connecting", attempt: 1 }

  constructor(options: ConnectionOptions) {
    this.options = options
  }

  get current(): TerminalState {
    return this.state
  }

  /** Connects with the terminal's current size. */
  connect(cols: number, rows: number): void {
    this.cols = cols
    this.rows = rows
    this.open()
  }

  /** A positive SSH probe supersedes the reconnect timer in every mounted tab. */
  machineStatus(status: Pick<MachineStatus, "state" | "waking">): void {
    if (status.waking || status.state !== "online") {
      if (status.waking || status.state !== "unknown") this.wasUnavailable = true
      return
    }
    if (!this.wasUnavailable) return
    this.wasUnavailable = false
    if (this.options.reconnect === false) return
    if (this.state.kind === "waiting" ||
        (this.state.kind === "failed" && (!this.state.code || RETRYABLE.has(this.state.code)))) {
      this.retry()
    }
  }

  /** Starts over after a detach, an end or a failure. */
  retry(): void {
    if (this.closed) return
    this.attempt = 0
    this.open()
  }

  send(data: string | Uint8Array): void {
    if (!this.ready || this.socket?.readyState !== OPEN) return
    for (const chunk of inputChunks(data)) this.socket.send(chunk)
  }

  resize(cols: number, rows: number): void {
    if (cols === this.cols && rows === this.rows) return
    this.cols = cols
    this.rows = rows
    if (this.ready && this.socket?.readyState === OPEN) {
      this.socket.send(resizeMessage(cols, rows))
    }
  }

  /** Reads some of the session's history. One question at a time. */
  history(request: HistoryRequest): Promise<HistoryAnswer> {
    if (!this.ready || this.socket?.readyState !== OPEN) return Promise.reject(new HistoryInterrupted("not connected"))
    if (this.asking) return Promise.reject(new Error("the history is being read already"))
    const id = ++this.asked
    this.socket.send(JSON.stringify({ type: "history", id, ...request }))
    return new Promise((resolve, reject) => {
      const timer = (this.options.setTimer ?? setTimeout)(
        () => this.answered(id, null, new Error("the machine takes too long")), HISTORY_TIMEOUT)
      this.asking = { id, timer, resolve, reject }
    })
  }

  private answered(id: number, answer: HistoryAnswer | null, error: Error): void {
    const asking = this.asking
    if (asking?.id !== id) return
    this.asking = null
    ;(this.options.clearTimer ?? clearTimeout)(asking.timer as ReturnType<typeof setTimeout>)
    if (answer) asking.resolve(answer)
    else asking.reject(error)
  }

  private interruptHistory(): void {
    if (this.asking) this.answered(this.asking.id, null, new HistoryInterrupted("the connection was lost"))
  }

  /** For good: the terminal is going away. */
  close(): void {
    this.closed = true
    this.cancelTimer()
    this.drop()
  }

  private setState(state: TerminalState): void {
    this.state = state
    this.options.onState(state)
  }

  private cancelTimer(): void {
    if (this.timer !== null) {
      ;(this.options.clearTimer ?? clearTimeout)(this.timer as ReturnType<typeof setTimeout>)
      this.timer = null
    }
  }

  private cancelVerification(): void {
    this.verification?.abort()
    this.verification = undefined
  }

  private drop(): void {
    this.cancelVerification()
    this.interruptHistory()
    const socket = this.socket
    this.socket = null
    this.ready = false
    if (socket) {
      socket.onopen = socket.onmessage = socket.onclose = socket.onerror = null
      socket.close(1000)
    }
  }

  private open(): void {
    this.cancelTimer()
    this.drop()
    this.attempt += 1
    this.outcome = null
    this.setState({ kind: "connecting", attempt: this.attempt })
    const sizeAtOpen = { cols: this.cols, rows: this.rows }
    const make = this.options.openSocket ?? ((url: string) => new WebSocket(url) as unknown as SocketLike)
    const socket = make(this.options.url(sizeAtOpen.cols, sizeAtOpen.rows))
    socket.binaryType = "arraybuffer"
    this.socket = socket
    socket.onmessage = (event) => {
      if (typeof event.data === "string") {
        this.onText(event.data, sizeAtOpen)
      } else if (event.data instanceof ArrayBuffer) {
        this.options.onOutput(new Uint8Array(event.data))
      }
    }
    socket.onclose = () => this.onClose()
  }

  private onText(text: string, sizeAtOpen: { cols: number; rows: number }): void {
    const message = parseServerMessage(text)
    if (!message) return
    switch (message.type) {
      case "passkey": {
        const socket = this.socket
        if (!socket || !this.options.verify || this.ready || this.verification) return
        const controller = new AbortController()
        this.verification = controller
        this.options.verify(message.publicKey, controller.signal).then(result => {
          if (!controller.signal.aborted && socket === this.socket && !this.ready)
            socket.send(JSON.stringify(result))
        }).catch(() => {
          if (controller.signal.aborted || socket !== this.socket) return
          this.outcome = { kind: "failed", code: "passkey", message: "Passkey verification cancelled or unavailable." }
          socket.close(1000)
        })
        break
      }
      case "ready":
        this.cancelVerification()
        this.ready = true
        this.attempt = 0
        this.setState({ kind: "open" })
        // The terminal changed size while connecting.
        if (this.cols !== sizeAtOpen.cols || this.rows !== sizeAtOpen.rows) {
          this.socket?.send(resizeMessage(this.cols, this.rows))
        }
        break
      case "history":
        this.answered(message.id, message.answer, new Error(message.error))
        break
      case "exit":
        this.outcome = exitState(message.ended, message.status)
        break
      case "error":
        if (message.code !== null && RETRYABLE.has(message.code)) {
          this.lastError = { reason: message.error, code: message.code }
        } else {
          this.outcome = { kind: "failed", message: message.error, code: message.code }
        }
        break
    }
  }

  private onClose(): void {
    this.cancelVerification()
    this.interruptHistory()
    this.socket = null
    this.ready = false
    if (this.closed) return
    if (this.outcome) {
      this.setState(this.outcome)
      return
    }
    const reason = this.lastError?.reason || "lost the connection"
    const code = this.lastError?.code ?? null
    this.lastError = null
    if (this.options.reconnect === false) {
      this.setState({ kind: "failed", message: reason, code })
      return
    }
    if (this.attempt >= MAX_ATTEMPTS) {
      this.setState({ kind: "failed", message: `${reason}; gave up after ${MAX_ATTEMPTS} tries`, code })
      return
    }
    const next = this.attempt + 1
    const seconds = retryDelay(next)
    this.setState({ kind: "waiting", attempt: next, seconds, reason, ...(code && { code }) })
    this.timer = (this.options.setTimer ?? setTimeout)(() => {
      this.timer = null
      this.open()
    }, seconds * 1000)
  }
}

/**
 * How a terminal that exited ends. tmux exits with 0 when detached; another
 * status means it could not attach (what it said is on the screen).
 */
export function exitState(ended: boolean, status: number | null): TerminalState {
  if (ended) return { kind: "ended" }
  if (status !== null && status !== 0) {
    return {
      kind: "failed",
      message: `tmux stopped with status ${status} (see the terminal); the session goes on`,
      code: "attach_failed",
    }
  }
  return { kind: "detached" }
}

/** What to show over the terminal, if anything. */
export function stateText(state: TerminalState): string {
  switch (state.kind) {
    case "connecting":
      return state.attempt > 1 ? `Reconnecting (try ${state.attempt})…` : "Connecting…"
    case "open":
      return ""
    case "waiting":
      return `${capitalize(state.reason)}. Trying again in ${state.seconds} s…`
    case "detached":
      return "Detached. The session goes on."
    case "ended":
      return "The session ended."
    case "failed":
      return capitalize(state.message)
  }
}

function capitalize(text: string): string {
  return text.charAt(0).toUpperCase() + text.slice(1)
}
