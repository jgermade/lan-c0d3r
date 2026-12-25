import { describe, expect, it } from "vitest"
import { machineJson } from "./fixtures"
import { attachUrl, parseMachine, parseSession, parseSessions, SESSION_NAME } from "./api"
import {
  binaryStringBytes,
  canWakeTerminal,
  exitState,
  HistoryInterrupted,
  INPUT_CHUNK,
  inputChunks,
  MAX_ATTEMPTS,
  parseServerMessage,
  resizeMessage,
  retryDelay,
  type SocketLike,
  stateText,
  TerminalConnection,
  type TerminalState,
} from "./terminal"

class FakeSocket implements SocketLike {
  binaryType = "blob"
  readyState = 0
  sent: (string | Uint8Array)[] = []
  closedWith: number | null = null
  onopen: ((event: unknown) => void) | null = null
  onmessage: ((event: { data: unknown }) => void) | null = null
  onclose: ((event: { code: number }) => void) | null = null
  onerror: ((event: unknown) => void) | null = null

  constructor(readonly url: string) {}

  send(data: string | Uint8Array): void {
    this.sent.push(data)
  }
  close(code?: number): void {
    this.closedWith = code ?? 1005
  }
  // What the server does.
  accept(): void {
    this.readyState = 1
    this.text({ type: "ready" })
  }
  text(value: unknown): void {
    this.onmessage?.({ data: JSON.stringify(value) })
  }
  output(text: string): void {
    this.onmessage?.({ data: new TextEncoder().encode(text).buffer })
  }
  drop(code = 1006): void {
    this.readyState = 3
    this.onclose?.({ code })
  }
}

function harness(reconnect = true, verify?: (options: PublicKeyCredentialRequestOptionsJSON, signal: AbortSignal) => Promise<unknown>) {
  const sockets: FakeSocket[] = []
  const states: TerminalState[] = []
  const output: string[] = []
  const timers: { run: () => void; ms: number }[] = []
  const connection = new TerminalConnection({
    reconnect, verify,
    url: (cols, rows) => `ws://gw/attach?cols=${cols}&rows=${rows}`,
    onOutput: (data) => output.push(new TextDecoder().decode(data)),
    onState: (state) => states.push(state),
    openSocket: (url) => {
      const socket = new FakeSocket(url)
      sockets.push(socket)
      return socket
    },
    setTimer: (run, ms) => {
      const timer = { run, ms }
      timers.push(timer)
      return timer
    },
    clearTimer: (timer) => {
      const index = timers.indexOf(timer as (typeof timers)[number])
      if (index >= 0) timers.splice(index, 1)
    },
  })
  const last = () => sockets[sockets.length - 1]
  const fire = () => {
    const timer = timers.shift()
    if (!timer) throw new Error("no timer")
    timer.run()
    return timer.ms
  }
  return { connection, sockets, states, output, timers, last, fire }
}

describe("server messages", () => {
  it("are read strictly", () => {
    expect(parseServerMessage('{"type":"ready"}')).toEqual({ type: "ready" })
    expect(parseServerMessage('{"type":"exit","ended":true,"status":0}')).toEqual({
      type: "exit",
      ended: true,
      status: 0,
    })
    expect(parseServerMessage('{"type":"error","code":"no_session","error":"gone"}')).toEqual({
      type: "error",
      code: "no_session",
      error: "gone",
    })
    for (const bad of ["", "ready", "[]", '{"type":"exit"}', '{"type":"error"}', '{"type":"other"}', "null"]) {
      expect(parseServerMessage(bad), bad).toBeNull()
    }
  })

  it("resizes are JSON", () => {
    expect(JSON.parse(resizeMessage(120, 40))).toEqual({ type: "resize", cols: 120, rows: 40 })
  })
})

describe("input", () => {
  it("is UTF-8 in pieces the server takes", () => {
    expect(inputChunks("ñ")).toEqual([new Uint8Array([0xc3, 0xb1])])
    expect(inputChunks("")).toEqual([])
    const big = inputChunks("x".repeat(INPUT_CHUNK * 2 + 1))
    expect(big.map((chunk) => chunk.length)).toEqual([INPUT_CHUNK, INPUT_CHUNK, 1])
  })

  it("binary strings are one byte per character", () => {
    expect(binaryStringBytes("\x1b[M\xff")).toEqual(new Uint8Array([0x1b, 0x5b, 0x4d, 0xff]))
  })
})

describe("attach URLs and sessions", () => {
  it("follow the page's scheme and escape the parts", () => {
    expect(attachUrl({ protocol: "http:", host: "gw:8080" }, 3, "work", 100, 30)).toBe(
      "ws://gw:8080/api/machines/3/sessions/work/attach?cols=100&rows=30",
    )
    expect(attachUrl({ protocol: "https:", host: "lan.example" }, 3, "a-b_1", 1, 1)).toBe(
      "wss://lan.example/api/machines/3/sessions/a-b_1/attach?cols=1&rows=1",
    )
  })

  it("names follow the server's rule", () => {
    for (const good of ["main", "a", "Agent_2", "x".repeat(40)]) expect(SESSION_NAME.test(good), good).toBe(true)
    for (const bad of ["", "-x", "a b", "a;b", "=a", "ñ", "x".repeat(41)]) expect(SESSION_NAME.test(bad), bad).toBe(false)
  })

  it("sessions are checked", () => {
    const session = {
      name: "work",
      created_at: 1,
      activity_at: 2,
      attached: 0,
      windows: 1,
      running: false,
      exit_status: 3,
      profile: 1,
      keep_awake: "full",
      remote_control: null,
    }
    expect(parseSessions([session])).toEqual([session])
    expect(() => parseSession({ ...session, name: "a b" })).toThrow()
    expect(() => parseSession({ ...session, attached: "0" })).toThrow()
    expect(() => parseSession({ ...session, keep_awake: "always" })).toThrow()
    expect(() => parseSession({ ...session, running: undefined })).toThrow()
    expect(() => parseSessions({})).toThrow()
  })
})

describe("a terminal connection", () => {
  it("answers only on the socket that requested verification", async () => {
    const { connection, last } = harness(false, async () => ({ id: "proof" }))
    connection.connect(80, 24)
    const challenge = { type: "passkey", publicKey: { challenge: "abc" } }
    const first = last()
    first.text(challenge)
    connection.retry()
    await Promise.resolve()
    expect(first.sent).toEqual([])
    expect(last().sent).toEqual([])
    last().text(challenge)
    await Promise.resolve()
    expect(last().sent).toEqual([JSON.stringify({ id: "proof" })])
    expect(connection.current.kind).toBe("connecting")
  })

  it("attaches, passes bytes and resizes", () => {
    const { connection, last, states, output } = harness()
    connection.connect(100, 30)
    expect(last().url).toBe("ws://gw/attach?cols=100&rows=30")
    expect(last().binaryType).toBe("arraybuffer")
    expect(states).toEqual([{ kind: "connecting", attempt: 1 }])

    connection.send("lost before ready")
    last().accept()
    expect(states.at(-1)).toEqual({ kind: "open" })
    last().output("hello")
    expect(output).toEqual(["hello"])

    connection.send("ls\r")
    connection.resize(120, 40)
    connection.resize(120, 40)
    expect(last().sent).toEqual([new TextEncoder().encode("ls\r"), resizeMessage(120, 40)])
  })

  it("sends the size that changed while connecting", () => {
    const { connection, last } = harness()
    connection.connect(100, 30)
    connection.resize(90, 20)
    expect(last().sent).toEqual([])
    last().accept()
    expect(last().sent).toEqual([resizeMessage(90, 20)])
  })

  it("reconnects with backoff when the connection drops", () => {
    const { connection, sockets, last, states, fire } = harness()
    connection.connect(100, 30)
    last().accept()
    last().drop()
    expect(states.at(-1)).toEqual({ kind: "waiting", attempt: 1, seconds: 1, reason: "lost the connection" })
    expect(fire()).toBe(1000)
    expect(sockets).toHaveLength(2)
    // The machine is unreachable for a while: the waits grow.
    last().text({ type: "error", code: "unreachable", error: "the machine does not answer" })
    last().drop(1011)
    expect(states.at(-1)).toMatchObject({ kind: "waiting", seconds: 2, reason: "the machine does not answer" })
    expect(fire()).toBe(2000)
    // Back: the count starts over.
    last().accept()
    last().drop()
    expect(fire()).toBe(1000)
  })

  it("gives up after a number of tries", () => {
    const { connection, last, states, fire } = harness()
    connection.connect(100, 30)
    for (let attempt = 1; attempt < MAX_ATTEMPTS; attempt++) {
      last().drop()
      fire()
    }
    last().drop()
    expect(states.at(-1)).toMatchObject({ kind: "failed", code: null })
    expect(retryDelay(1)).toBe(1)
    expect(retryDelay(5)).toBe(16)
    expect(retryDelay(20)).toBe(30)
  })

  it("stops on detach, end and refusals, until retried", () => {
    const { connection, sockets, last, states, timers } = harness()
    connection.connect(100, 30)
    last().accept()
    last().text({ type: "exit", ended: false, status: 0 })
    last().drop(1000)
    expect(states.at(-1)).toEqual({ kind: "detached" })
    expect(timers).toHaveLength(0)

    connection.retry()
    expect(sockets).toHaveLength(2)
    last().text({ type: "error", code: "no_session", error: "no session has that name" })
    last().drop(1011)
    expect(states.at(-1)).toEqual({ kind: "failed", message: "no session has that name", code: "no_session" })
    expect(timers).toHaveLength(0)

    connection.retry()
    last().accept()
    last().text({ type: "exit", ended: true, status: 0 })
    last().drop(1000)
    expect(states.at(-1)).toEqual({ kind: "ended" })
  })

  it("a failed attach is not a detach", () => {
    expect(exitState(false, 0)).toEqual({ kind: "detached" })
    expect(exitState(false, null)).toEqual({ kind: "detached" })
    expect(exitState(true, 1)).toEqual({ kind: "ended" })
    expect(exitState(false, 1)).toMatchObject({ kind: "failed", code: "attach_failed" })
  })

  it("closing stops everything", () => {
    const { connection, sockets, last, timers } = harness()
    connection.connect(100, 30)
    last().drop()
    expect(timers).toHaveLength(1)
    connection.close()
    expect(timers).toHaveLength(0)
    connection.retry()
    expect(sockets).toHaveLength(1)

    const other = harness()
    other.connection.connect(100, 30)
    other.last().accept()
    other.connection.close()
    expect(other.last().closedWith).toBe(1000)
  })

  it("states read well", () => {
    expect(stateText({ kind: "connecting", attempt: 1 })).toBe("Connecting…")
    expect(stateText({ kind: "connecting", attempt: 3 })).toBe("Reconnecting (try 3)…")
    expect(stateText({ kind: "waiting", attempt: 1, seconds: 2, reason: "lost the connection" })).toBe(
      "Lost the connection. Trying again in 2 s…",
    )
    expect(stateText({ kind: "open" })).toBe("")
  })
})

it("does not replace a lost direct shell without an explicit request", () => {
  const { connection, last, timers, states, sockets } = harness(false)
  connection.connect(80, 24)
  last().accept()
  last().drop()
  expect(timers).toHaveLength(0)
  expect(states.at(-1)?.kind).toBe("failed")
  connection.retry()
  expect(sockets).toHaveLength(2)
})

describe("terminal Wake-on-LAN", () => {
  const offline = { state: "offline", waking: false } as const
  const online = { state: "online", waking: false } as const

  it("offers Wake on a failed SSH probe or offline status, only for configured machines", () => {
    const machine = parseMachine(machineJson({ mac: "02:00:00:00:00:01" }))
    const { connection, last } = harness()
    connection.connect(80, 24)
    expect(canWakeTerminal(machine, connection.current)).toBe(false)
    last().text({ type: "error", code: "unreachable", error: "Host is unreachable" })
    last().drop()
    expect(canWakeTerminal(machine, connection.current)).toBe(true)
    machine.status.state = "offline"
    expect(canWakeTerminal(machine, { kind: "connecting", attempt: 2 })).toBe(true)
    expect(canWakeTerminal(machine, { kind: "open" })).toBe(false)
    expect(canWakeTerminal(machine, { kind: "failed", code: "key_refused", message: "Denied" })).toBe(false)
    expect(canWakeTerminal({ ...machine, mac: null }, connection.current)).toBe(false)
    expect(canWakeTerminal({ ...machine, power_method: "none" }, connection.current)).toBe(false)
  })

  it("cancels the delay once per returning machine in every waiting session", () => {
    const tabs = [harness(), harness()]
    for (const { connection, last } of tabs) {
      connection.connect(80, 24)
      last().drop()
      connection.machineStatus(online)
      connection.machineStatus(offline)
      connection.machineStatus({ ...offline, waking: true })
    }
    for (const { connection, timers, sockets, last } of tabs) {
      expect(sockets).toHaveLength(1)
      connection.machineStatus(online)
      expect(timers).toHaveLength(0)
      expect(sockets).toHaveLength(2)
      last().drop()
      connection.machineStatus(online)
      expect(sockets).toHaveLength(2)
    }
  })

  it("resumes exhausted retries but leaves direct shells, detachments and refusals alone", () => {
    const { connection, last, fire } = harness()
    connection.connect(80, 24)
    connection.machineStatus(offline)
    for (let n = 1; n <= MAX_ATTEMPTS; n++) {
      last().drop()
      if (n < MAX_ATTEMPTS) fire()
    }
    expect(connection.current.kind).toBe("failed")
    connection.machineStatus(online)
    expect(connection.current).toEqual({ kind: "connecting", attempt: 1 })
    for (const message of [null, { type: "exit", ended: false, status: 0 }, { type: "error", code: "key_refused", error: "Denied" }]) {
      const tab = harness(message !== null)
      tab.connection.connect(80, 24)
      if (message) tab.last().text(message)
      tab.last().drop()
      tab.connection.machineStatus(offline)
      tab.connection.machineStatus(online)
      expect(tab.sockets).toHaveLength(1)
    }
  })
})

it("uses the gateway socket route, not a machine SSH route, for the local shell", () => {
  expect(attachUrl({ protocol: "https:", host: "gateway.local" }, -1, null, 100, 30))
    .toBe("wss://gateway.local/api/host/shell?cols=100&rows=30")
})

describe("reading the history", () => {
  const answer = {
    pane: "%1", left: 0, top: 0, width: 80, height: 24, alternate: false, program_mouse: false, tmux_mouse: true,
    mode: false, size: 5, limit: 10000, from: 3, rows: ["a"], checked: [],
  }
  const connected = () => {
    const sockets: FakeSocket[] = []
    const timers: (() => void)[] = []
    const connection = new TerminalConnection({
      url: () => "ws://x", onOutput: () => undefined, onState: () => undefined,
      openSocket: (url) => { const socket = new FakeSocket(url); sockets.push(socket); return socket },
      setTimer: (run) => timers.push(run), clearTimer: () => undefined,
    })
    connection.connect(80, 24)
    return { connection, socket: sockets[0], timers }
  }

  it("matches each answer with its question", async () => {
    const { connection, socket } = connected()
    await expect(connection.history({ count: 10 })).rejects.toThrow(HistoryInterrupted)
    socket.accept()
    const first = connection.history({ count: 10, col: 1, row: 2 })
    expect(JSON.parse(socket.sent[0] as string)).toEqual({ type: "history", id: 1, count: 10, col: 1, row: 2 })
    await expect(connection.history({ count: 1 })).rejects.toThrow(/already/)
    socket.text({ type: "history", id: 9, ...answer })
    socket.text({ type: "history", id: 1, ...answer })
    await expect(first).resolves.toMatchObject({ from: 3, rows: ["a"] })
    const second = connection.history({ count: 1 })
    socket.text({ type: "history", id: 2, error: "no session has that name", code: "no_session" })
    await expect(second).rejects.toThrow("no session has that name")
  })

  it("does not wait for ever, nor for a connection that went", async () => {
    const { connection, socket, timers } = connected()
    socket.accept()
    const slow = connection.history({ count: 1 })
    timers[0]()
    await expect(slow).rejects.toThrow(/too long/)
    const cut = connection.history({ count: 1 })
    socket.drop()
    await expect(cut).rejects.toThrow(HistoryInterrupted)
  })
})
