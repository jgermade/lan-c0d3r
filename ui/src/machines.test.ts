import { describe, expect, it } from "vitest"
import { parseMachine, type MachineStatus } from "./api"
import { machineJson } from "./fixtures"
import {
  ago,
  emptyForm,
  formFromMachine,
  inputFromForm,
  inputWith,
  macHint,
  sshTarget,
  statusParts,
  statusView,
  wakeBlocker,
} from "./machines"

const machine = (changes: Record<string, unknown> = {}) => parseMachine(machineJson(changes))
const status = (changes: Partial<MachineStatus>): MachineStatus => ({ ...machine().status, ...changes })

const statusDetail = (...args: Parameters<typeof statusParts>) => statusParts(...args).map(part => part.text).join(" · ")

describe("the machine form", () => {
  it("round-trips a machine", () => {
    const original = machine({ mac: "aa:bb:cc:00:11:22", wol_target: "192.168.1.255", wol_port: 7 })
    const result = inputFromForm(formFromMachine(original))
    expect(result).toEqual({
      input: {
        name: "mac-mini-1",
        host: "192.168.1.20",
        ssh_user: "coder",
        ssh_port: 22,
        mac: "aa:bb:cc:00:11:22",
        power_method: "wol",
        wol_target: "192.168.1.255",
        wol_port: 7,
        color: null,
      },
    })
  })

  it("sends blank optional fields as unset and trims the rest", () => {
    const form = { ...emptyForm(), name: " mini ", host: "10.0.0.2 ", ssh_user: "coder", ssh_port: "" }
    expect(inputFromForm(form)).toEqual({
      input: {
        name: "mini",
        host: "10.0.0.2",
        ssh_user: "coder",
        mac: null,
        power_method: "wol",
        wol_target: null,
        wol_port: null,
        color: null,
      },
    })
  })

  it("refuses ports that are not 1 to 65535", () => {
    for (const bad of ["0", "65536", "22a", "-1", "1e3", "2 2"]) {
      expect(inputFromForm({ ...emptyForm(), ssh_port: bad })).toEqual({
        error: { field: "ssh_port", message: "use a port from 1 to 65535" },
      })
    }
    expect(inputFromForm({ ...emptyForm(), wol_port: "70000" })).toMatchObject({ error: { field: "wol_port" } })
  })

  it("changes one field of a saved machine", () => {
    expect(inputWith(machine(), { mac: "aa:bb:cc:00:11:22" })).toMatchObject({
      name: "mac-mini-1",
      mac: "aa:bb:cc:00:11:22",
    })
  })
})

describe("statuses", () => {
  it("label each state, with waking on top until online", () => {
    expect(statusView(status({ state: "online" }))).toEqual({ label: "online", tone: "ok" })
    expect(statusView(status({ state: "offline", waking: true }))).toEqual({ label: "waking…", tone: "busy" })
    expect(statusView(status({ state: "online", waking: true })).label).toBe("online")
    expect(statusView(status({ state: "no_ssh" })).tone).toBe("warn")
    expect(statusView(status({ state: "unknown" })).tone).toBe("muted")
  })

  it("does not mistake an unreachable gateway for an offline machine", () => {
    const cached = status({ state: "online", checked_at: 100, latency_ms: 3, ssh_banner: "ssh" })
    expect(statusView(cached, false)).toEqual({ label: "unknown", tone: "muted" })
    expect(statusView(status({ state: "offline", waking: true }), false)).toEqual({ label: "unknown", tone: "muted" })
    expect(statusDetail(cached, 125, false)).toBe("Last checked 25 s ago")
    expect(statusDetail(cached, 165, false)).toBe("Last checked 1 min ago")
    expect(statusDetail(status({}), 125, false)).toBe("Not verified")
    expect(cached.state).toBe("online")
    expect(cached.checked_at).toBe(100)
    expect(statusView(cached, true)).toEqual({ label: "online", tone: "ok" })
  })

  it("keeps the same probe fields when the counters change width", () => {
    const online = status({ state: "online", checked_at: 100, ssh_banner: "ssh", latency_ms: 1 })
    const before = statusParts(online, 100)
    const after = statusParts({ ...online, latency_ms: 125 }, 111)
    expect(before.map(part => part.kind)).toEqual(["detail", "latency", "age"])
    expect(after.map(part => part.kind)).toEqual(before.map(part => part.kind))
    expect(after.map(part => part.text)).toEqual(["ssh", "125 ms", "checked 11 s ago"])
  })

  it("reserves the probe line while waiting for the first wake check", () => {
    const pending = status({ state: "offline", waking: true })
    expect(statusParts(pending, 100)).toEqual([{ kind: "detail", text: "Awaiting first check…" }])
    expect(statusParts(pending, 100, false)).toEqual([{ kind: "detail", text: "Not verified" }])
    expect(statusDetail({ ...pending, checked_at: 100 }, 100)).toBe("checked just now")
  })

  it("describe the last probe", () => {
    const now = 1_000
    expect(
      statusDetail(status({ state: "online", checked_at: now - 2, ssh_banner: "SSH-2.0-OpenSSH_9.6", latency_ms: 3 }), now),
    ).toBe("SSH-2.0-OpenSSH_9.6 · 3 ms · checked just now")
    expect(statusDetail(status({ state: "offline", checked_at: now - 90, detail: "no answer (timed out)" }), now)).toBe(
      "no answer (timed out) · checked 1 min ago",
    )
  })

  it("say how long ago", () => {
    expect(ago(100, 100)).toBe("just now")
    expect(ago(100, 130)).toBe("30 s ago")
    expect(ago(0, 7200)).toBe("2 h ago")
    expect(ago(0, 3 * 86400)).toBe("3 d ago")
    expect(ago(200, 100)).toBe("just now")
  })
})

describe("MAC hints", () => {
  const seen = (mac: string | null, seenMac: string | null) =>
    machine({ mac, status: { ...machineJson().status, seen_mac: seenMac } })

  it("suggest the seen MAC when none is set", () => {
    expect(macHint(seen(null, "aa:bb:cc:00:11:22"))).toEqual({ kind: "suggest", mac: "aa:bb:cc:00:11:22" })
  })

  it("warn when the seen MAC differs", () => {
    expect(macHint(seen("aa:bb:cc:00:11:22", "10:20:30:40:50:60"))).toEqual({
      kind: "mismatch",
      mac: "10:20:30:40:50:60",
    })
    expect(macHint(seen("AA:BB:CC:00:11:22", "aa:bb:cc:00:11:22"))).toBeNull()
    expect(macHint(seen("aa:bb:cc:00:11:22", null))).toBeNull()
  })
})

describe("labels", () => {
  it("explain why a machine cannot be woken", () => {
    expect(wakeBlocker(machine())).toMatch(/MAC/)
    expect(wakeBlocker(machine({ mac: "aa:bb:cc:00:11:22", power_method: "none" }))).toMatch(/no power-on/)
    expect(wakeBlocker(machine({ mac: "aa:bb:cc:00:11:22" }))).toBeNull()
  })

  it("write SSH targets as people type them", () => {
    expect(sshTarget(machine())).toBe("coder@192.168.1.20")
    expect(sshTarget(machine({ host: "fe80::1", ssh_port: 2222 }))).toBe("coder@[fe80::1]:2222")
  })
})
