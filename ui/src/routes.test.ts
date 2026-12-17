import { describe, expect, it } from "vitest"
import { parseRoute, sessionsHref, terminalHref } from "./routes"
import { sessionInfo, sessionsBlocker, suggestName } from "./sessions"
import { capabilitiesJson } from "./fixtures"
import { parseCapabilities, type Machine, type TmuxSession } from "./api"

describe("routes", () => {
  it("read terminals and machines from the hash", () => {
    expect(parseRoute("#/m/3/s/work")).toEqual({ page: "terminal", machine: 3, session: "work" })
    expect(parseRoute(terminalHref(12, "a-b_1"))).toEqual({ page: "terminal", machine: 12, session: "a-b_1" })
    expect(parseRoute(sessionsHref(4))).toEqual({ page: "machines", sessionsFor: 4 })
    expect(parseRoute("")).toEqual({ page: "machines", sessionsFor: null })
  })

  it("send anything odd to the machines page", () => {
    for (const hash of ["#/m/x/s/work", "#/m/3/s/a%20b", "#/m/3/s/%E0", "#/m/3/s/", "#/m/3/s/a/b", "#/m/1234567890"]) {
      expect(parseRoute(hash), hash).toEqual({ page: "machines", sessionsFor: null })
    }
  })
})

describe("sessions", () => {
  const session = (name: string, extra: Partial<TmuxSession> = {}): TmuxSession => ({
    name,
    created_at: 0,
    activity_at: 0,
    attached: 0,
    windows: 1,
    ...extra,
  })

  it("suggest a free name", () => {
    expect(suggestName([])).toBe("main")
    expect(suggestName([session("main"), session("main-2")])).toBe("main-3")
  })

  it("describe themselves", () => {
    expect(sessionInfo(session("a"))).toBe("1 window · not attached")
    expect(sessionInfo(session("a", { windows: 3, attached: 2 }))).toBe("3 windows · attached 2 times")
  })

  it("need SSH and tmux", () => {
    const capabilities = parseCapabilities(capabilitiesJson())
    const machine = (state: string, caps: unknown) =>
      ({ ssh: { state, key_verified_at: null, capabilities: caps } }) as unknown as Machine
    expect(sessionsBlocker(machine("needs_key", null))).toBe("set up SSH first")
    expect(sessionsBlocker(machine("ready", null))).toMatch(/test the connection/)
    expect(sessionsBlocker(machine("ready", capabilities))).toBeNull()
    const noTmux = { ...capabilities!, tools: { ...capabilities!.tools, tmux: null } }
    expect(sessionsBlocker(machine("ready", noTmux))).toMatch(/tmux was not found/)
  })
})
