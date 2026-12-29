import { describe, expect, it } from "vitest"
import {
  ApiError,
  createApi,
  parseCapabilities,
  parseEnrollment,
  parseMachine,
  parseOptionalTmuxInstall,
  parseTmuxInstall,
  type Fetch,
} from "./api"
import { copyText } from "./clipboard"
import { capabilitiesJson, enrollmentJson, machineJson, tmuxInstallJson } from "./fixtures"
import {
  canInstallTmux,
  canRemoveLine,
  capabilityNotes,
  installStateView,
  platformLabel,
  sleepBlocker,
  sshErrorHint,
  sshView,
  tmuxCommand,
  toolSummary,
  toolGroups,
  toolViews,
  versionNumber,
} from "./machines"

it("keeps unavailable runners with the other runners in a stable order", () => {
  const groups = toolGroups(parseCapabilities(capabilitiesJson())!)
  expect(groups[0].tools.map((tool) => tool.label)).toEqual(["Shell", "Antigravity", "Claude", "Codex", "OpenCode", "Copilot"])
  expect(groups.map((group) => group.tools.map((tool) => tool.name))).toEqual([
    ["shell", "agy", "claude", "codex", "opencode", "copilot"],
    ["tmux", "colima", "docker", "kiri"],
  ])
})

const jsonResponse = (body: unknown, status = 200) =>
  new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } })

const ready = (capabilities: Record<string, unknown> | null = capabilitiesJson()) =>
  parseMachine(machineJson({ ssh: { state: "ready", key_verified_at: 5, capabilities } }))

describe("SSH responses", () => {
  it("parse what the server sends", () => {
    const enrollment = parseEnrollment(
      enrollmentJson({ state: "ready", key_verified_at: 5, capabilities: capabilitiesJson() }),
    )
    expect(enrollment.capabilities?.tools.tmux?.path).toBe("/opt/homebrew/bin/tmux")
    expect(enrollment.capabilities?.tools.agy).toBeNull()
    expect(enrollment.capabilities?.sleep).toEqual({ method: "pmset", pmset: "/usr/bin/pmset" })
    expect(enrollment.host_key.pinned).toBeNull()
    expect(parseMachine(machineJson()).ssh.state).toBe("needs_host_key")
  })

  it("reject shapes the UI does not know", () => {
    expect(() => parseMachine(machineJson({ ssh: { state: "maybe", key_verified_at: null } }))).toThrow(
      /known SSH state/,
    )
    expect(() => parseCapabilities(capabilitiesJson({ sleep: { method: "magic" } }))).toThrow(/unknown method/)
    expect(() => parseCapabilities(capabilitiesJson({ docker_contexts: "colima" }))).toThrow(/list of strings/)
    expect(() => parseEnrollment(enrollmentJson({ host_key: null }))).toThrow(/host_key/)
  })

  it("keep tools a newer server adds out, and missing ones as null", () => {
    const tools = { tmux: null, future: { path: "/x", version: null } }
    const capabilities = parseCapabilities(capabilitiesJson({ tools }))
    expect(Object.keys(capabilities?.tools ?? {})).toEqual(["tmux", "colima", "kiri", "docker", "claude", "agy", "codex", "opencode", "copilot", "brew"])
    expect(capabilities?.tools.colima).toBeNull()
  })

  it("parse screen listener capabilities and allow absent/null values", () => {
    expect(parseCapabilities(capabilitiesJson())?.screen).toBeNull()
    const withScreen = parseCapabilities(
      capabilitiesJson({
        screen: {
          vnc_5900: true,
          vnc_5900_ipv6: false,
          vnc_other_ports: [5901],
          rdp_3389: false,
          session_type: "wayland",
        },
      }),
    )
    expect(withScreen?.screen).toEqual({
      vnc_5900: true,
      vnc_5900_ipv6: false,
      vnc_other_ports: [5901],
      rdp_3389: false,
      session_type: "wayland",
    })
    expect(() => parseCapabilities(capabilitiesJson({ screen: "yes" }))).toThrow(/screen is not an object/)
  })
})

describe("SSH requests", () => {
  it("go to the right paths, with the fingerprint the user saw", async () => {
    const seen: string[] = []
    const bodies: unknown[] = []
    const fetchFn: Fetch = async (input, init) => {
      seen.push(`${init?.method} ${input}`)
      bodies.push(typeof init?.body === "string" ? JSON.parse(init.body) : undefined)
      if (input.endsWith("/rotate")) return jsonResponse({ removed_lines: 1, warning: null })
      if (init?.method === "DELETE" || input.endsWith("/sleep")) return new Response(null, { status: 204 })
      return jsonResponse(enrollmentJson())
    }
    const api = createApi(fetchFn)
    await api.getSsh(2)
    await api.scanHostKey(2)
    await api.pinHostKey(2, "SHA256:abc")
    await api.detect(2)
    await expect(api.rotateKey(2)).resolves.toEqual({ removed_lines: 1, warning: null })
    await api.resetKey(2)
    await api.sleepMachine(2)
    await api.deleteMachine(2, true)
    await api.deleteMachine(2)
    expect(seen).toEqual([
      "GET /api/machines/2/ssh",
      "POST /api/machines/2/ssh/scan",
      "POST /api/machines/2/ssh/pin",
      "POST /api/machines/2/ssh/detect",
      "POST /api/machines/2/ssh/rotate",
      "POST /api/machines/2/ssh/reset",
      "POST /api/machines/2/sleep",
      "DELETE /api/machines/2?remove_line=true",
      "DELETE /api/machines/2",
    ])
    expect(bodies[2]).toEqual({ fingerprint: "SHA256:abc" })
  })

  it("sends one enrollment POST with the exact selected account and fingerprint, without redirect or retry", async () => {
    const calls: Array<{ path: string; init?: RequestInit }> = []
    const input = { user: "coder", host: "box.lan", port: 22, fingerprint: "SHA256:abc", password: "fixture-password", windows: false, code: "123456" }
    const api = createApi(async (path, init) => {
      calls.push({ path, init })
      return new Response(null, { status: 302, headers: { location: "https://example.test/sign-in" } })
    })
    await expect(api.enrollSsh(2, input)).rejects.toBeInstanceOf(ApiError)
    expect(calls).toHaveLength(1)
    expect(calls[0].path).toBe("/api/machines/2/ssh/enroll")
    expect(calls[0].init?.method).toBe("POST")
    expect(calls[0].init?.redirect).toBe("manual")
    expect(JSON.parse(String(calls[0].init?.body))).toEqual(input)
  })

  it("carry the error code", async () => {
    const api = createApi(async () => jsonResponse({ error: "refused", code: "key_refused" }, 409))
    const error = await api.detect(1).catch((e) => e)
    expect(error).toBeInstanceOf(ApiError)
    expect(error).toMatchObject({ status: 409, code: "key_refused", field: null })
  })
})

describe("SSH views", () => {
  it("label each state", () => {
    expect(sshView(ready().ssh)).toEqual({ label: "SSH ready", tone: "ok" })
    const changed = parseMachine(machineJson({ ssh: { state: "host_key_changed", key_verified_at: 5 } }))
    expect(sshView(changed.ssh).tone).toBe("bad")
    expect(sshView(parseMachine(machineJson()).ssh).label).toBe("SSH not set up")
  })

  it("presents cached SSH readiness as unverified, then restores it after recovery", () => {
    const cached = ready().ssh
    const cap = cached.capabilities
    expect(sshView(cached, false)).toEqual({ label: "SSH unverified", tone: "muted" })
    expect(cached.state).toBe("ready")
    expect(cached.capabilities).toBe(cap)
    expect(sshView(cached, true)).toEqual({ label: "SSH ready", tone: "ok" })
  })

  it("show the platform and the tools", () => {
    const capabilities = parseCapabilities(capabilitiesJson())!
    expect(platformLabel(capabilities)).toBe("macOS 26.1 · arm64")
    expect(platformLabel({ ...capabilities, os: "linux", os_name: null, os_version: null, arch: "x86_64" })).toBe(
      "Linux · x86_64",
    )
    const tools = toolViews(capabilities)
    expect(tools.map((tool) => [tool.label, tool.detail, tool.found])).toEqual([
      ["tmux", "3.5a", true],
      ["Colima", "0.9.1, stopped", true],
      ["Kiri", "", false],
      ["Docker", "28.3.0", true],
      ["Claude", "2.0.31", true],
      ["Antigravity", "", false],
      ["Codex", "0.80.0", true],
      ["OpenCode", "", false],
      ["Copilot", "", false],
    ])
    expect(tools[0]?.title).toBe("/opt/homebrew/bin/tmux")
  })

  it("sum the tools up for the card", () => {
    expect(toolSummary(parseCapabilities(capabilitiesJson())!)).toEqual({
      found: ["tmux", "Colima", "Docker", "Claude", "Codex"],
      missing: ["Kiri", "Antigravity", "OpenCode", "Copilot"],
    })
  })

  it("find version numbers", () => {
    expect(versionNumber("tmux next-3.6")).toBe("3.6")
    expect(versionNumber("Docker version 28.3.0, build 38b7060")).toBe("28.3.0")
    expect(versionNumber("no digits")).toBe("")
    expect(versionNumber(null)).toBe("")
  })

  it("note what to fix", () => {
    const capabilities = parseCapabilities(capabilitiesJson())!
    expect(capabilityNotes(capabilities)).toEqual([])
    const linux = {
      ...capabilities,
      os: "linux",
      os_name: "Ubuntu",
      admin: true,
      sleep: null,
      tools: { ...capabilities.tools, tmux: null, brew: null },
    }
    const notes = capabilityNotes(linux)
    expect(notes).toHaveLength(3)
    expect(notes[0]).toContain("sudo apt install tmux")
    expect(notes[1]).toContain("administrator")
    expect(notes[2]).toContain("sudoers")
    const withBrew = { ...linux, tools: { ...linux.tools, brew: capabilities.tools.brew } }
    expect(capabilityNotes(withBrew)[0]).toContain("Install tmux on the machine's card")
  })

  it("say how to get tmux", () => {
    const mac = parseCapabilities(capabilitiesJson({ tools: { ...capabilitiesJson().tools, tmux: null } }))!
    const linux = (os_name: string | null, brew = false) => ({
      ...mac,
      os: "linux",
      os_name,
      tools: { ...mac.tools, brew: brew ? mac.tools.brew : null },
    })
    expect(tmuxCommand(mac)).toBe("brew install tmux")
    expect(tmuxCommand({ ...mac, tools: { ...mac.tools, brew: null } })).toBe("brew install tmux")
    expect(tmuxCommand(linux("Ubuntu"))).toBe("sudo apt install tmux")
    expect(tmuxCommand(linux("Debian GNU/Linux"))).toBe("sudo apt install tmux")
    expect(tmuxCommand(linux("Fedora Linux"))).toBe("sudo dnf install tmux")
    expect(tmuxCommand(linux("Arch Linux"))).toBe("sudo pacman -S tmux")
    expect(tmuxCommand(linux("Ubuntu", true))).toBe("brew install tmux")
    expect(tmuxCommand(linux("Gentoo"))).toBeNull()
    expect(tmuxCommand(linux(null))).toBeNull()
    expect(tmuxCommand({ ...mac, os: "freebsd", tools: { ...mac.tools, brew: null } })).toBeNull()

    const tools = (changes: Record<string, unknown>) => capabilitiesJson({ tools: { ...capabilitiesJson().tools, ...changes } })
    expect(canInstallTmux(ready(tools({ tmux: null })))).toBe(true)
    expect(canInstallTmux(ready(tools({ tmux: null, brew: null })))).toBe(false)
    expect(canInstallTmux(ready())).toBe(false)
    expect(canInstallTmux(ready(null))).toBe(false)
    const notReady = parseMachine(machineJson({ ssh: { state: "needs_key", key_verified_at: null, capabilities: tools({ tmux: null }) } }))
    expect(canInstallTmux(notReady)).toBe(false)
  })

  it("start and poll a tmux install through the API", async () => {
    const calls: string[] = []
    let gets = 0
    const fetch: Fetch = async (url, init) => {
      const method = init?.method ?? "GET"
      calls.push(`${method} ${url}`)
      if (method === "POST") return jsonResponse(tmuxInstallJson(), 202)
      gets += 1
      return jsonResponse(gets === 1 ? null : tmuxInstallJson({ state: "succeeded", finished_at: 20 }))
    }
    const api = createApi(fetch)
    const started = await api.installTmux(7)
    expect(started.state).toBe("running")
    expect(started.log).toContain("Fetching tmux")
    await expect(api.getTmuxInstall(7)).resolves.toBeNull()
    const finished = await api.getTmuxInstall(7)
    expect(finished?.state).toBe("succeeded")
    expect(finished?.finished_at).toBe(20)
    expect(calls).toEqual([
      "POST /api/machines/7/ssh/install-tmux",
      "GET /api/machines/7/ssh/install-tmux",
      "GET /api/machines/7/ssh/install-tmux",
    ])
  })

  it("validate and label tmux install states", () => {
    expect(parseOptionalTmuxInstall(null)).toBeNull()
    expect(parseTmuxInstall(tmuxInstallJson()).state).toBe("running")
    expect(() => parseTmuxInstall(tmuxInstallJson({ state: "paused" }))).toThrow(/install state/)
    expect(() =>
      parseMachine(machineJson({ ssh: { state: "ready", key_verified_at: 5, capabilities: null, tmux_install: "bad" } })),
    ).toThrow(/tmux_install/)
    expect(installStateView("running")).toEqual({ label: "installing…", tone: "busy" })
    expect(installStateView("succeeded")).toEqual({ label: "installed", tone: "ok" })
    expect(installStateView("failed")).toEqual({ label: "failed", tone: "bad" })
  })

  it("say when sleep and line removal are possible", () => {
    expect(sleepBlocker(ready())).toBeNull()
    expect(sleepBlocker(ready(null))).toContain("test the connection")
    expect(sleepBlocker(ready(capabilitiesJson({ os: "linux", sleep: null })))).toContain("sudoers")
    expect(sleepBlocker(parseMachine(machineJson()))).toBe("set up SSH first")
    expect(canRemoveLine(ready())).toBe(true)
    expect(canRemoveLine(parseMachine(machineJson()))).toBe(false)
  })

  it("hint at the fix for an error code", () => {
    expect(sshErrorHint("key_refused", ready())).toContain("as coder")
    expect(sshErrorHint("key_refused", ready())).toContain("step 2")
    expect(sshErrorHint("unreachable", ready())).toContain("from the gateway")
    expect(sshErrorHint("password_refused", ready())).toContain("password authentication")
    expect(sshErrorHint(null, ready())).toBe("")
  })
})

describe("copyText", () => {
  it("uses the Clipboard API in a secure context", async () => {
    const written: string[] = []
    const host = {
      isSecureContext: true,
      navigator: { clipboard: { writeText: async (text: string) => void written.push(text) } },
    }
    await expect(copyText("hello", host)).resolves.toBe(true)
    expect(written).toEqual(["hello"])
  })

  it("falls back to a selected textarea on plain HTTP", async () => {
    const events: string[] = []
    const area = {
      value: "",
      readOnly: false,
      style: {} as Record<string, string>,
      select: () => events.push(`select ${area.value}`),
      remove: () => events.push("remove"),
    }
    const document = {
      createElement: () => area,
      body: { append: () => events.push("append") },
      execCommand: (command: string) => events.push(command) > 0,
    } as unknown as Document
    const writeText = async () => {
      throw new Error("must not be used")
    }
    await expect(copyText("line", { isSecureContext: false, navigator: { clipboard: { writeText } }, document })).resolves.toBe(
      true,
    )
    expect(events).toEqual(["append", "select line", "copy", "remove"])
    await expect(copyText("line", { isSecureContext: false })).resolves.toBe(false)
  })
})

it("recognizes Windows without suggesting tmux or POSIX key cleanup", () => {
  const machine = ready({ ...capabilitiesJson(), os: "windows", os_name: "Windows", windows_helper: true, tools: {} })
  const caps = machine.ssh.capabilities!
  expect(caps.windows_helper).toBe(true)
  expect(caps.windows_opencode_helper).toBe(false)
  expect(parseCapabilities({ ...capabilitiesJson(), windows_opencode_helper: true })?.windows_opencode_helper).toBe(true)
  expect(caps.windows_copilot_helper).toBe(false)
  expect(parseCapabilities({ ...capabilitiesJson(), windows_copilot_helper: true })?.windows_copilot_helper).toBe(true)
  expect(capabilityNotes(caps).join(" ")).not.toContain("tmux")
  expect(canRemoveLine(machine)).toBe(false)
})
