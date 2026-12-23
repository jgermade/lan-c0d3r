// A separate read-only channel for verified dashboard observations. Never
// send commands over this socket or share a terminal's WebSocket.
import { parseMachines, parseSessions, type Machine, type TmuxSession } from "./api"

export interface SessionObservation {
  machine_id: number
  observed_at: number
  sessions: TmuxSession[] | null
}

export interface EventsSnapshot {
  machines: Machine[]
  sessions: SessionObservation[]
}

export function parseEventsSnapshot(raw: unknown): EventsSnapshot {
  if (!raw || typeof raw !== "object") throw new Error("invalid events frame")
  const data = raw as Record<string, unknown>
  if (data.type !== "snapshot" || !Array.isArray(data.sessions)) throw new Error("invalid events snapshot")
  const machines = parseMachines(data.machines)
  const ids = new Set(machines.map(machine => machine.id))
  const seen = new Set<number>()
  const sessions = data.sessions.map((raw: unknown) => {
    if (!raw || typeof raw !== "object") throw new Error("invalid session observation")
    const entry = raw as Record<string, unknown>
    const id = entry.machine_id
    const observed = entry.observed_at
    if (typeof id !== "number" || !ids.has(id) || seen.has(id) ||
        typeof observed !== "number" || !Number.isSafeInteger(observed) || observed < 0) {
      throw new Error("invalid session observation")
    }
    seen.add(id)
    return { machine_id: id, observed_at: observed, sessions: entry.sessions === null ? null : parseSessions(entry.sessions) }
  })
  if (seen.size !== ids.size) throw new Error("incomplete events snapshot")
  return { machines, sessions }
}

export const EVENTS_TIMEOUT_MS = 15_000
export const EVENTS_RETRY_MAX_MS = 30_000

type EventSocket = Pick<WebSocket, "addEventListener" | "close">
interface Options {
  snapshot: (snapshot: EventsSnapshot) => void
  state: (live: boolean) => void
  open?: (url: string) => EventSocket
  origin?: string
}

/** A snapshot, not an open TCP socket alone, establishes data availability.
 * Every new upgrade authenticates normally. A bounded server-side tunnel
 * lease results in a normal close and immediate fresh upgrade. */
export function watchEvents({ snapshot, state, open = url => new WebSocket(url), origin = location.origin }: Options) {
  const url = new URL("/api/events", origin)
  url.protocol = url.protocol === "https:" ? "wss:" : "ws:"
  let socket: EventSocket | null = null
  let timer: ReturnType<typeof setTimeout> | undefined
  let deadline: ReturnType<typeof setTimeout> | undefined
  let live = false
  let active = false
  let blocked = false
  let delay = 1000
  const report = (next: boolean) => {
    if (live === next) return
    live = next
    state(next)
  }
  const clear = () => {
    clearTimeout(deadline)
    clearTimeout(timer)
    deadline = undefined
    timer = undefined
  }
  const disconnect = () => {
    const old = socket
    socket = null
    clear()
    old?.close()
    report(false)
  }
  const reconnect = (immediately = false) => {
    if (!active || blocked || socket || timer !== undefined) return
    const wait = immediately ? 0 : delay
    if (!immediately) delay = Math.min(delay * 2, EVENTS_RETRY_MAX_MS)
    timer = setTimeout(() => {
      timer = undefined
      connect()
    }, wait)
  }
  function connect() {
    if (!active || blocked || socket) return
    let current: EventSocket
    try { current = open(url.href) } catch { reconnect(); return }
    socket = current
    const fail = (immediate = false) => {
      if (socket !== current) return
      disconnect()
      reconnect(immediate)
    }
    const arm = () => {
      clearTimeout(deadline)
      deadline = setTimeout(() => fail(), EVENTS_TIMEOUT_MS)
    }
    arm()
    current.addEventListener("message", event => {
      if (socket !== current) return
      try {
        const data = (event as MessageEvent).data
        if (typeof data !== "string") throw new Error("non-text event")
        const frame = parseEventsSnapshot(JSON.parse(data))
        delay = 1000
        arm()
        report(true)
        snapshot(frame)
      } catch {
        fail()
      }
    })
    current.addEventListener("error", () => fail())
    current.addEventListener("close", event => {
      // Only a valid stream's intentional lease close is immediately retried.
      fail(live && (event as CloseEvent).code === 1000 && (event as CloseEvent).reason === "renew access")
    })
  }
  return {
    start() { if (active) return; active = true; connect() },
    stop() { active = false; disconnect() },
    // An explicit Intergate access challenge invalidates the event stream;
    // no existing channel can be used to sidestep reauthorization.
    block(value: boolean) {
      if (blocked === value) return
      blocked = value
      if (blocked) disconnect()
      else { delay = 1000; connect() }
    },
    live: () => live,
  }
}
