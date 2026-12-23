import { afterEach, expect, it, vi } from "vitest"
import { EVENTS_TIMEOUT_MS, parseEventsSnapshot, watchEvents } from "./events"
import { machineJson } from "./fixtures"

const frame = { type: "snapshot", machines: [machineJson()], sessions: [{ machine_id: 1, observed_at: 20, sessions: [] }] }

class Socket extends EventTarget {
  close = vi.fn()
  message(value: unknown) {
    this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(value) }))
  }
  end(code: number, reason = "") {
    this.dispatchEvent(Object.assign(new Event("close"), { code, reason }))
  }
}

function harness() {
  const sockets: Socket[] = []
  const snapshots = vi.fn()
  const states = vi.fn()
  const open = vi.fn(() => {
    const s = new Socket()
    sockets.push(s)
    return s
  })
  const stream = watchEvents({ snapshot: snapshots, state: states, open, origin: "https://gateway.example" })
  stream.start()
  return { stream, sockets, snapshots, states, open }
}

afterEach(() => vi.useRealTimers())

it("uses complete authenticated snapshots, including null for unknown sessions", () => {
  expect(parseEventsSnapshot(frame).machines[0].name).toBe("mac-mini-1")
  expect(parseEventsSnapshot({ ...frame, sessions: [{ machine_id: 1, observed_at: 0, sessions: null }] }).sessions[0].sessions).toBeNull()
  expect(() => parseEventsSnapshot({ ...frame, sessions: [] })).toThrow()
  expect(() => parseEventsSnapshot({ ...frame, sessions: [{ machine_id: 2, observed_at: 0, sessions: [] }] })).toThrow()
})

it("marks the WS live only after a valid snapshot; stale frames cannot restore a stopped stream", () => {
  vi.useFakeTimers()
  const { stream, sockets, snapshots, states, open } = harness()
  expect(open).toHaveBeenCalledWith("wss://gateway.example/api/events")
  expect(stream.live()).toBe(false)
  sockets[0].message(frame)
  expect(stream.live()).toBe(true)
  expect(snapshots).toHaveBeenCalledOnce()
  expect(states).toHaveBeenCalledWith(true)
  stream.stop()
  sockets[0].message(frame)
  expect(snapshots).toHaveBeenCalledOnce()
  expect(stream.live()).toBe(false)
})

it("falls back on a stalled or invalid stream and reconnects with a fresh snapshot", async () => {
  vi.useFakeTimers()
  const { stream, sockets, states, snapshots } = harness()
  sockets[0].message(frame)
  await vi.advanceTimersByTimeAsync(EVENTS_TIMEOUT_MS)
  expect(sockets[0].close).toHaveBeenCalledOnce()
  expect(states.mock.calls).toEqual([[true], [false]])
  await vi.advanceTimersByTimeAsync(1000)
  expect(sockets).toHaveLength(2)
  sockets[0].message(frame)
  expect(snapshots).toHaveBeenCalledOnce()
  sockets[1].message(frame)
  expect(states.mock.calls).toEqual([[true], [false], [true]])
  sockets[1].message({ type: "unexpected" })
  expect(stream.live()).toBe(false)
  stream.stop()
})

it("requires a fresh upgrade at the tunnel lease and stops on explicit access rejection", async () => {
  vi.useFakeTimers()
  const { stream, sockets, snapshots, states } = harness()
  sockets[0].message(frame)
  sockets[0].end(1000, "renew access")
  await vi.advanceTimersByTimeAsync(0)
  expect(sockets).toHaveLength(2)
  sockets[1].message(frame)
  stream.block(true)
  sockets[1].message(frame)
  expect(stream.live()).toBe(false)
  expect(snapshots).toHaveBeenCalledTimes(2)
  await vi.advanceTimersByTimeAsync(60_000)
  expect(sockets).toHaveLength(2)
  stream.block(false)
  expect(sockets).toHaveLength(3)
  sockets[2].message(frame)
  expect(states.mock.calls).toEqual([[true], [false], [true], [false], [true]])
  stream.stop()
})
