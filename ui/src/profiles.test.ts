import { describe, expect, it } from "vitest"
import { createApi, parseCapabilities, parseLinks, parseProfile, parseProfiles, type Fetch } from "./api"
import { capabilitiesJson, profileJson } from "./fixtures"
import { linkView } from "./links"
import {
  argsFromText,
  awakeNote,
  commandFor,
  resumed,
  resumeKind,
  commandLine,
  emptyProfileForm,
  envFromText,
  fill,
  formFromProfile,
  inputFromProfileForm,
  missingProgram,
  nameBase,
  profileBlocker,
  shellWord,
} from "./profiles"

const jsonResponse = (body: unknown, status = 200) =>
  new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } })

const claude = () => parseProfile(profileJson())
const mac = () => parseCapabilities(capabilitiesJson())!

describe("profile responses", () => {
  it("are checked", () => {
    const custom = profileJson({ id: 3, builtin: null, name: "Shell job", env: { A: "1" } })
    expect(parseProfiles([profileJson(), custom]).map((profile) => profile.name)).toEqual(["Claude Code", "Shell job"])
    expect(parseProfile(custom).env).toEqual({ A: "1" })
    expect(() => parseProfile(profileJson({ args: "--remote-control" }))).toThrow(/list of strings/)
    expect(() => parseProfile(profileJson({ env: { A: 1 } }))).toThrow(/env/)
    expect(() => parseProfile(profileJson({ keep_awake: "yes" }))).toThrow(/boolean/)
    expect(() => parseProfiles({})).toThrow()
  })

  it("links are a list of strings", () => {
    expect(parseLinks({ links: ["https://a.example/x"] })).toEqual(["https://a.example/x"])
    expect(() => parseLinks({ links: [1] })).toThrow()
    expect(() => parseLinks([])).toThrow()
  })

  it("capabilities say what keeps the machine awake, and older ones still read", () => {
    expect(mac().keep_awake).toEqual({ method: "caffeinate", caffeinate: "/usr/bin/caffeinate" })
    expect(mac().locale).toBe("en_US.UTF-8")
    const linux = parseCapabilities(
      capabilitiesJson({ keep_awake: { method: "systemd_inhibit", inhibit: "/usr/bin/systemd-inhibit", what: "idle" } }),
    )
    expect(linux?.keep_awake).toEqual({ method: "systemd_inhibit", inhibit: "/usr/bin/systemd-inhibit", what: "idle" })
    const { locale: _locale, keep_awake: _awake, ...older } = capabilitiesJson()
    expect(parseCapabilities(older)).toMatchObject({ locale: null, keep_awake: null })
    expect(() => parseCapabilities(capabilitiesJson({ keep_awake: { method: "magic" } }))).toThrow(/unknown method/)
    expect(() =>
      parseCapabilities(capabilitiesJson({ keep_awake: { method: "systemd_inhibit", inhibit: "/x", what: "all" } })),
    ).toThrow(/unknown what/)
    expect(() => parseCapabilities(capabilitiesJson({ locale: 1 }))).toThrow(/locale/)
  })
})

describe("profile and session requests", () => {
  it("go to the right paths, with the right bodies", async () => {
    const seen: string[] = []
    const bodies: unknown[] = []
    const session = {
      name: "claude",
      created_at: 1,
      activity_at: 1,
      attached: 0,
      windows: 1,
      running: true,
      exit_status: null,
      profile: 1,
      keep_awake: "full",
    }
    const fetchFn: Fetch = async (input, init) => {
      seen.push(`${init?.method} ${input}`)
      bodies.push(typeof init?.body === "string" ? JSON.parse(init.body) : undefined)
      if (init?.method === "DELETE" || input.endsWith("/restart")) return new Response(null, { status: 204 })
      if (input.endsWith("/links")) return jsonResponse({ links: ["https://claude.ai/code/x"] })
      if (input.includes("/sessions")) return jsonResponse(session, 201)
      if (input === "/api/profiles" && init?.method === "GET") return jsonResponse([profileJson()])
      return jsonResponse(profileJson())
    }
    const api = createApi(fetchFn)
    const input = inputFromProfileForm(formFromProfile(claude()))
    if (!("input" in input)) throw new Error("the built-in profile's form should be valid")

    await api.listProfiles()
    await api.getProfile(1)
    await api.createProfile(input.input)
    await api.updateProfile(1, input.input)
    await api.resetProfile(1)
    await api.deleteProfile(4)
    await api.createSession(2, { name: "main" })
    await expect(api.createSession(2, { name: "claude", profile: 1, folder: "~/work" })).resolves.toMatchObject({
      profile: 1,
    })
    await api.restartSession(2, "claude")
    await expect(api.sessionLinks(2, "claude")).resolves.toEqual(["https://claude.ai/code/x"])
    expect(seen).toEqual([
      "GET /api/profiles",
      "GET /api/profiles/1",
      "POST /api/profiles",
      "PUT /api/profiles/1",
      "POST /api/profiles/1/reset",
      "DELETE /api/profiles/4",
      "POST /api/machines/2/sessions",
      "POST /api/machines/2/sessions",
      "POST /api/machines/2/sessions/claude/restart",
      "GET /api/machines/2/sessions/claude/links",
    ])
    expect(bodies[2]).toEqual({
      name: "Claude Code",
      program: "claude",
      args: ["--remote-control", "{session} on {machine}"],
      folder: "~",
      env: {},
      keep_awake: true,
      login_hint: "The first time, Claude Code asks you to sign in.",
      remote_hint: "Open the session named \u201c{session} on {machine}\u201d.",
    })
    expect(bodies[6]).toEqual({ name: "main", profile: null, folder: null })
    expect(bodies[7]).toEqual({ name: "claude", profile: 1, folder: "~/work" })
  })
})

describe("profile previews", () => {
  it("fill in the placeholders", () => {
    expect(fill("{session} on {machine}, {session}", "main", "mini")).toBe("main on mini, main")
    expect(fill("{other}", "main", "mini")).toBe("{other}")
  })

  it("quote words as a shell would need them", () => {
    expect(shellWord("--remote-control")).toBe("--remote-control")
    expect(shellWord("~/work/{session}")).toBe("~/work/{session}")
    expect(shellWord("main on mini")).toBe("'main on mini'")
    expect(shellWord("it's")).toBe(`'it'\\''s'`)
    expect(shellWord("")).toBe("''")
    expect(shellWord("$HOME")).toBe("'$HOME'")
  })

  it("show the command", () => {
    expect(commandLine(claude())).toBe("claude --remote-control '{session} on {machine}'")
    expect(commandFor(claude(), "claude", "mac-mini-1")).toBe("claude --remote-control 'claude on mac-mini-1'")
  })
})

describe("the profile form", () => {
  it("round-trips a profile", () => {
    const profile = parseProfile(profileJson({ env: { A: "1", B: "x=y" }, keep_awake: false }))
    const form = formFromProfile(profile)
    expect(form.args).toBe("--remote-control\n{session} on {machine}")
    expect(form.env).toBe("A=1\nB=x=y")
    const result = inputFromProfileForm(form)
    expect(result).toEqual({
      input: {
        name: profile.name,
        program: profile.program,
        args: profile.args,
        folder: "~",
        env: { A: "1", B: "x=y" },
        keep_awake: false,
        login_hint: profile.login_hint,
        remote_hint: profile.remote_hint,
      },
    })
  })

  it("reads arguments one per line", () => {
    expect(argsFromText("--a\r\n\n  \nb c\n")).toEqual(["--a", "b c"])
    expect(argsFromText("")).toEqual([])
  })

  it("reads NAME=value lines and says which one is wrong", () => {
    expect(envFromText("A=1\n\n_B=\nC= spaced ")).toEqual({ env: { A: "1", _B: "", C: " spaced " } })
    expect(envFromText("A=1\nnot a line")).toEqual({ error: expect.stringContaining("line 2") })
    expect(envFromText("1A=x")).toEqual({ error: expect.stringContaining("line 1") })
    expect(envFromText("=x")).toEqual({ error: expect.stringContaining("line 1") })
    expect(envFromText("A=1\nA=2")).toEqual({ error: "A is set twice" })
  })

  it("asks for a name and a program", () => {
    expect(inputFromProfileForm(emptyProfileForm())).toEqual({
      error: { field: "name", message: expect.any(String) },
    })
    expect(inputFromProfileForm({ ...emptyProfileForm(), name: "x" })).toEqual({
      error: { field: "program", message: expect.any(String) },
    })
    expect(inputFromProfileForm({ ...emptyProfileForm(), name: "x", program: "y", env: "bad" })).toEqual({
      error: { field: "env", message: expect.any(String) },
    })
    const blank = inputFromProfileForm({ ...emptyProfileForm(), name: " x ", program: " y ", folder: " " })
    expect(blank).toMatchObject({ input: { name: "x", program: "y", folder: "~/c0d3r", args: [], env: {} } })
  })
})

describe("profiles on a machine", () => {
  it("need their agent installed", () => {
    const agy = parseProfile(profileJson({ id: 2, builtin: "agy", name: "Antigravity CLI", program: "agy" }))
    const codex = parseProfile(profileJson({ id: 3, builtin: "codex", name: "Codex CLI", program: "codex" }))
    expect(missingProgram(claude(), mac())).toBeNull()
    expect(missingProgram(agy, mac())).toBe("agy")
    expect(missingProgram(codex, mac())).toBeNull()
    const withoutCodex = parseCapabilities(capabilitiesJson({ tools: { ...capabilitiesJson().tools, codex: null } }))!
    expect(missingProgram(codex, withoutCodex)).toBe("codex")
    const opencode = parseProfile(profileJson({ id: 4, builtin: "opencode", program: "opencode", args: [] }))
    expect(missingProgram(opencode, mac())).toBe("opencode")
    const withOpenCode = parseCapabilities(capabilitiesJson({ tools: {
      ...capabilitiesJson().tools, opencode: { path: "/Users/coder/.opencode/bin/opencode", version: "2.0.0" },
    } }))!
    expect(missingProgram(opencode, withOpenCode)).toBeNull()
    const copilot = parseProfile(profileJson({ id: 5, builtin: "copilot", program: "copilot", args: [] }))
    expect(missingProgram(copilot, mac())).toBe("copilot")
    const withCopilot = parseCapabilities(capabilitiesJson({ tools: {
      ...capabilitiesJson().tools, copilot: { path: "/opt/homebrew/bin/copilot", version: "GitHub Copilot CLI 1.0.0" },
    } }))!
    expect(missingProgram(copilot, withCopilot)).toBeNull()
    expect(profileBlocker(agy, mac())).toMatch(/^agy was not found on this machine/)
    const other = parseProfile(profileJson({ builtin: null, program: "/usr/bin/htop" }))
    expect(missingProgram(other, mac())).toBeNull()
    expect(missingProgram(agy, null)).toBeNull()
  })

  it("say what keeps the machine awake", () => {
    expect(awakeNote(claude(), mac())).toMatch(/^caffeinate keeps the Mac awake/)
    const inhibit = (what: string) =>
      parseCapabilities(capabilitiesJson({ keep_awake: { method: "systemd_inhibit", inhibit: "/x", what } }))
    expect(awakeNote(claude(), inhibit("sleep_and_idle"))).toMatch(/^systemd-inhibit keeps the machine awake/)
    expect(awakeNote(claude(), inhibit("idle"))).toMatch(/idle sleep.*machine-setup/)
    expect(awakeNote(claude(), parseCapabilities(capabilitiesJson({ keep_awake: null })))).toMatch(/no way/)
    expect(awakeNote(parseProfile(profileJson({ keep_awake: false })), mac())).toMatch(/does not keep/)
  })

  it("suggest session names", () => {
    const agy = parseProfile(profileJson({ builtin: "agy", name: "Antigravity CLI", program: "agy", folder: "~/c0d3r" }))
    const codex = parseProfile(profileJson({ builtin: "codex", name: "Codex CLI", program: "codex", folder: "~/c0d3r" }))
    expect(nameBase(null)).toBe("sh")
    expect(nameBase(null, "~/c0d3r")).toBe("sh-c0d3r")
    expect(nameBase(null, "~")).toBe("sh-home")
    expect(nameBase(null, "/")).toBe("sh-root")
    expect(nameBase(agy)).toBe("ag-c0d3r")
    expect(nameBase(codex)).toBe("cx-c0d3r")
    const opencode = parseProfile(profileJson({ builtin: "opencode", name: "OpenCode", program: "opencode", folder: "~/c0d3r" }))
    expect(nameBase(opencode)).toBe("oc-c0d3r")
    const copilot = parseProfile(profileJson({ builtin: "copilot", name: "GitHub Copilot CLI", program: "copilot", folder: "~/c0d3r" }))
    expect(nameBase(copilot)).toBe("cp-c0d3r")
    expect(nameBase(claude())).toBe("cc-home")
    expect(nameBase(claude(), "~/c0d3r/lan-c0d3r/")).toBe("cc-lan-c0d3r")
    const named = (name: string) => parseProfile(profileJson({ builtin: null, name, folder: "~/c0d3r" }))
    expect(nameBase(named("Code Review (fast)"))).toBe("code-review-fast-c0d3r")
    expect(nameBase(named("__ñandú__"))).toBe("and-c0d3r")
    expect(nameBase(named("¡¡¡"))).toBe("agent-c0d3r")
    expect(nameBase(named("x".repeat(40)), "~/".concat("y".repeat(40))).length).toBeLessThanOrEqual(34)
  })
})

describe("links", () => {
  it("open only http and https", () => {
    expect(linkView("https://claude.ai/oauth?code=1")).toEqual({
      href: "https://claude.ai/oauth?code=1",
      host: "claude.ai",
      text: "https://claude.ai/oauth?code=1",
    })
    expect(linkView("http://192.168.1.20:8080/").host).toBe("192.168.1.20:8080")
    for (const bad of ["javascript:alert(1)", "data:text/html,x", "file:///etc/passwd", "not a link", "https://"]) {
      expect(linkView(bad).href, bad).toBeNull()
    }
  })
})

it("starts from an earlier conversation the way each agent does", () => {
  const profile = (program: string, args: string[] = [], builtin: string | null = null) =>
    parseProfile(profileJson({ builtin, program, args }))
  const command = (...given: Parameters<typeof profile>) => commandFor(resumed(profile(...given)), "s", "m")
  expect(command("claude", ["--remote-control", "a"], "claude")).toBe("claude --remote-control a --resume")
  expect(command("copilot", [], "copilot")).toBe("copilot --resume")
  expect(command("codex", ["-m", "x"], "codex")).toBe("codex resume -m x")
  expect(command("opencode", [], "opencode")).toBe("opencode --continue")
  expect(command("agy", ["--remote-control"], "agy")).toBe("agy --remote-control --continue")
  expect(["claude", "codex", "copilot", "agy", "opencode"].map(name => resumeKind(profile(`/opt/${name}`))))
    .toEqual(["pick", "pick", "pick", "last", "last"])
  expect([null, profile("/bin/sh"), profile("claude", ["--resume=x"]), profile("codex", ["exec"]),
    profile("copilot", ["--connect"]), profile("opencode", ["--session", "x"])].map(resumeKind)).toEqual(Array(6).fill(null))
})
