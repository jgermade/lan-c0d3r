import { describe, expect, it } from "vitest"
import { DEVICES_HREF, PROFILES_HREF, parseRoute, screenHref, sessionsHref, terminalHref } from "./routes"
import { inRunnerOrder, quotaAgent, agentState, remoteControlState, runsLabel, sessionCards, sessionLayout, emptyAgentSlots, VISIBLE_AGENT_SLOTS, sessionInfo, sessionsBlocker, suggestName } from "./sessions"
import { capabilitiesJson, profileJson } from "./fixtures"
import { parseCapabilities, parseProfile, type Machine, type TmuxSession } from "./api"

describe("routes", () => {
  it("opens the passkey settings directly", () => {
    expect(parseRoute("#/appearance")).toEqual({ page: "appearance" })
    expect(parseRoute("#/security")).toEqual({ page: "security" })
  })

  it("read terminals and machines from the hash", () => {
    expect(parseRoute("#/m/3/s/work")).toEqual({ page: "terminal", machine: 3, session: "work" })
    expect(parseRoute(terminalHref(12, "a-b_1"))).toEqual({ page: "terminal", machine: 12, session: "a-b_1" })
    expect(parseRoute(sessionsHref(4))).toEqual({ page: "machines", sessionsFor: 4 })
    expect(parseRoute(screenHref(4))).toEqual({ page: "screen", machine: 4 })
    expect(parseRoute("")).toEqual({ page: "host" })
    expect(parseRoute(PROFILES_HREF)).toEqual({ page: "profiles" })
    expect(parseRoute(DEVICES_HREF)).toEqual({ page: "devices" })
  })

  it("send anything odd to the machines page", () => {
    for (const hash of ["#/profiles/1", "#/devices/1", "#/setup/abc", "#/m/x/s/work", "#/m/3/s/a%20b", "#/m/3/s/%E0", "#/m/3/s/", "#/m/3/s/a/b", "#/m/1234567890"]) {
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
    running: true,
    exit_status: null,
    profile: null,
    keep_awake: null,
    remote_control: null,
    ...extra,
  })

  it("groups by runner, keeping custom profiles and the full session identity", () => {
    const cap = parseCapabilities(capabilitiesJson())!
    const profiles = [
      parseProfile(profileJson({ id: 8, builtin: "codex", program: "codex" })),
      parseProfile(profileJson({ id: 10, builtin: "opencode", program: "opencode", args: [] })),
      parseProfile(profileJson({ id: 9, builtin: null, program: "/usr/bin/claude", name: "Review" })),
    ]
    const cards = sessionCards(cap, [
      session("cx-web", { profile: 8 }), session("cc-main", { profile: 9 }),
      session("oc-review", { profile: 10 }), session("sh-work"), session("work"), session("ag-script", { profile: 42 }),
    ], profiles)
    expect(cards.map(card => card.name)).toEqual(["shell", "agy", "claude", "codex", "opencode"])
    expect(cards[0].rows.map(row => row.label)).toEqual(["sh-work", "work", "ag-script"])
    expect(cards[1]).toMatchObject({ found: false, rows: [] })
    expect(cards[2].rows[0]).toMatchObject({ label: "main", custom: "Review" })
    expect(cards[3].profile?.id).toBe(8)
    expect(cards[3].rows[0]).toMatchObject({ label: "web", session: { name: "cx-web" } })
    expect(cards[4].rows[0]).toMatchObject({ label: "review", remote: null })
    expect(cards[4].profile?.id).toBe(10)
  })

  it("keeps shells in the toolbar and grouped agent cards, including custom/deleted profiles", () => {
    const cap = parseCapabilities(capabilitiesJson())!
    const profiles = [
      parseProfile(profileJson({ id: 8, builtin: "codex", program: "codex" })),
      parseProfile(profileJson({ id: 10, builtin: null, program: "my-agent", name: "Custom review" })),
    ]
    const layout = sessionLayout(cap, [
      session("cx-shell"), session("sh-agent", { profile: 8 }), session("cx-custom", { profile: 10 }),
      session("unknown", { profile: 42, running: false, exit_status: 1 }),
      session("cx-work", { profile: 8 }), session("cx-third", { profile: 8 }),
      session("cx-fourth", { profile: 8 }),
    ], profiles)
    expect(layout.shell.rows.map(row => row.session.name)).toEqual(["cx-shell"])
    expect(layout.agents.map(card => card.name)).toEqual(["agy", "claude", "codex", "opencode", "custom"])
    expect(layout.agents[2].rows.map(row => row.session.name)).toEqual(["sh-agent", "cx-work", "cx-third", "cx-fourth"])
    expect(layout.agents[4].rows.map(row => row.session.name)).toEqual(["cx-custom", "unknown"])
    expect(layout.agents[4].rows[0].custom).toBe("Custom review")
    expect(layout.agents[4].rows[1].state?.exited).toBe(true)
    expect(VISIBLE_AGENT_SLOTS).toBe(3)
    expect(emptyAgentSlots(0)).toEqual([0, 1, 2])
    expect(emptyAgentSlots(2)).toEqual([0])
    expect(emptyAgentSlots(3)).toEqual([])
    expect(emptyAgentSlots(4)).toEqual([])
  })

  it("groups the shelf by runner while keeping each card's row order", () => {
    const profiles = ["agy", "claude", "codex"].map((program, id) =>
      parseProfile(profileJson({ id: id + 1, program: "/bin/" + program, builtin: null })))
    const list = [session("ui", { profile: 3 }), session("review", { profile: 2 }),
      session("docs", { profile: 1 }), session("cx-shell"), session("main")]
    expect(inRunnerOrder(list, profiles).map(item => item.name)).toEqual(["cx-shell", "main", "docs", "review", "ui"])
  })

  it("only requests account percentages for the matching running profile", () => {
    const profile = (program: string, id: number) => parseProfile(profileJson({ id, program, builtin: program, args: [] }))
    const profiles = [profile("claude", 1), profile("agy", 2), profile("codex", 3), profile("opencode", 4)]
    const agent = (id: number | null) => quotaAgent(session("cc-main", { profile: id }), profiles)
    expect([agent(null), agent(1), agent(2), agent(3), agent(4)]).toEqual([null, null, "agy", "codex", null])
    expect(quotaAgent(session("agy", { profile: 2, running: false }), profiles)).toBeNull()
    profiles[2].env = { CODEX_HOME: "/another" }
    expect(agent(3)).toBeNull()
  })

  it("shows Claude usage only on its own running session", () => {
    const profiles = [parseProfile(profileJson({ id: 1, program: "claude", builtin: "claude" }))]
    const sample = session("cc-main", { profile: 1, claude_usage: { agent: "claude", description: null, groups: [] } })
    expect(quotaAgent(sample, profiles)).toBe("claude")
    expect(quotaAgent({ ...sample, running: false }, profiles)).toBeNull()
    expect(quotaAgent({ ...sample, profile: null }, profiles)).toBeNull()
  })

  it("suggest a free name", () => {
    expect(suggestName([])).toBe("main")
    expect(suggestName([session("main"), session("main-2")])).toBe("main-3")
    expect(suggestName([session("main")], "claude")).toBe("claude")
    expect(suggestName([session("claude")], "claude")).toBe("claude-2")
  })

  it("say what runs in them, and whether it still does", () => {
    const profiles = [parseProfile(profileJson())]
    expect(runsLabel(session("a"), profiles)).toBe("shell")
    expect(runsLabel(session("a", { profile: 1 }), profiles)).toBe("Claude Code")
    expect(runsLabel(session("a", { profile: 9 }), profiles)).toBe("a deleted profile")

    expect(agentState(session("a"))).toBeNull()
    expect(agentState(session("a", { profile: 1, keep_awake: "full" }))).toEqual({
      label: "running, keeping the machine awake",
      exited: false,
    })
    expect(agentState(session("a", { profile: 1, keep_awake: "idle" }))?.label).toBe("running, holding off idle sleep")
    expect(agentState(session("a", { profile: 1, keep_awake: "no" }))?.label).toBe("running")
    expect(agentState(session("a", { profile: 1, running: false, exit_status: 3 }))).toEqual({
      label: "exited (status 3)",
      exited: true,
    })
    expect(agentState(session("a", { profile: 1, running: false }))?.label).toBe("exited")

    expect(remoteControlState(session("a"), profiles)).toBeNull()
    expect(remoteControlState(session("a", { profile: 1, remote_control: true }), profiles)).toEqual({ enabled: true })
    expect(remoteControlState(session("a", { profile: 1, remote_control: false }), profiles)).toEqual({ enabled: false })
    expect(remoteControlState(session("a", { profile: 1, remote_control: null }), profiles)).toEqual({ enabled: true })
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
