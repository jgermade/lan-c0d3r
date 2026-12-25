import { describe, expect, it } from "vitest"
import { createApi, type Fetch } from "./api"
import { parseRoute, TUNNEL_HREF } from "./routes"
import { follow, isPage, TUNNEL } from "./tabs"
import {
  addKeyHint,
  checkText,
  isExposed,
  parseCheck,
  parseGateInfo,
  parseStatus,
  lifetimeText,
  parseTunnelPasskeys,
  parseTunnelView,
  previewUrl,
  stateText,
  untilText,
} from "./tunnel"

const settings = {
  kind: "intergate",
  dashboard: "https://gate.example.com",
  server: "gate.example.com:2222",
  host_key: "SHA256:4erd/dJVrN79c94hcR/2BHG+hq+e0POO7uT9nrvmrV0",
  domain: "gate.example.com",
  subdomain: "coders",
  url: "https://coders.gate.example.com",
  updated_at: 100,
}
const key = {
  public: "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIPehVo709AfI1ET1lojCNUdVpICeQjLDrjrndhRNRGQu lan-c0d3r",
  fingerprint: "SHA256:0F2gCyQmcs4okB3w8t9o7HlHvRSsLiPjarRsKK0TqAA",
  created_at: 90,
  verified_at: null,
}
const view = {
  settings,
  key,
  next_key: null,
  status: { state: "connected", since: 100, retry_at: null },
  check: { result: "not_checked", at: null },
  access: "totp",
  passkey_lapsed: false,
  passkey_ready: false,
  via: "lan",
}

const jsonResponse = (body: unknown, status = 200) =>
  new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } })

describe("the tunnel's view", () => {
  it("is read as the server sends it", () => {
    expect(parseTunnelView(view)).toEqual(view)
    const off = parseTunnelView({ ...view, settings: null, status: { state: "off", since: 1, retry_at: null } })
    expect(off.settings).toBeNull()
    const rotating = parseTunnelView({ ...view, next_key: { ...key, verified_at: 5 } })
    expect(rotating.next_key?.verified_at).toBe(5)
  })

  it("keeps what each state carries", () => {
    expect(parseStatus({ state: "host_key_changed", offered: "SHA256:x", since: 1, retry_at: null })).toEqual({
      state: "host_key_changed",
      offered: "SHA256:x",
      since: 1,
      retry_at: null,
    })
    expect(parseStatus({ state: "unreachable", error: "no answer", since: 1, retry_at: 9 })).toMatchObject({
      error: "no answer",
      retry_at: 9,
    })
    expect(parseCheck({ result: "not_reached", status: 302, at: 7 })).toEqual({ result: "not_reached", status: 302, at: 7 })
    expect(parseCheck({ result: "failed", error: "timed out", at: 7 })).toMatchObject({ error: "timed out" })
  })

  it("is refused when odd", () => {
    expect(() => parseTunnelView({ ...view, status: { state: "sleeping", since: 1, retry_at: null } })).toThrow(/sleeping/)
    expect(() => parseStatus({ state: "host_key_changed", since: 1, retry_at: null })).toThrow(/offered/)
    expect(() => parseCheck({ result: "not_reached", at: 1 })).toThrow(/status/)
    expect(() => parseTunnelView({ ...view, access: "yes" })).toThrow(/access/)
    expect(() => parseTunnelView({ ...view, via: "wifi" })).toThrow(/via/)
    // The address becomes a link: only https.
    expect(() => parseTunnelView({ ...view, settings: { ...settings, url: "javascript:alert(1)" } })).toThrow(/url/)
    expect(() => parseGateInfo({ dashboard: "http://gate", server: "a:1", host_key: "k", domain: "d", version: "" })).toThrow(
      /dashboard/,
    )
  })
})

describe("the words for the tunnel", () => {
  const parsed = parseTunnelView(view)

  it("say what to do when the key is refused", () => {
    const status = parseStatus({ state: "key_refused", since: 1, retry_at: 130 })
    const text = stateText(status, parsed.settings, 100)
    expect(text.tone).toBe("bad")
    expect(text.detail).toContain("subdomain coders in the dashboard (https://gate.example.com)")
    expect(text.detail).toContain("Next try in 30\u00a0s")
    expect(addKeyHint({ ...parsed.settings!, kind: "sish", dashboard: null })).toMatch(/operator/)
    expect(addKeyHint(null)).toMatch(/tunnel server/)
  })

  it("name every state", () => {
    const states = [
      { state: "off" },
      { state: "connecting" },
      { state: "connected" },
      { state: "key_refused" },
      { state: "forward_refused" },
      { state: "host_key_changed", offered: "SHA256:x" },
      { state: "unreachable", error: "no answer" },
      { state: "failed", error: "boom" },
    ]
    for (const state of states) {
      const text = stateText(parseStatus({ ...state, since: 1, retry_at: null }), parsed.settings, 1)
      expect(text.title, state.state).not.toBe("")
    }
    expect(stateText(parseStatus({ state: "connected", since: 1, retry_at: null }), parsed.settings, 1).tone).toBe("ok")
    expect(stateText(parseStatus({ state: "unreachable", error: "no answer", since: 1, retry_at: null }), parsed.settings, 1).title).toBe(
      "Cannot reach gate.example.com:2222",
    )
  })

  it("count down to the next try", () => {
    expect(untilText(100, 100)).toBe("now")
    expect(untilText(90, 100)).toBe("now")
    expect(untilText(105, 100)).toBe("in 5\u00a0s")
    expect(untilText(220, 100)).toBe("in 2\u00a0min")
  })

  it("warn only when a stranger got in and codes are not asked for", () => {
    expect(checkText(parseCheck({ result: "exposed", at: 1 })).tone).toBe("bad")
    expect(checkText(parseCheck({ result: "not_reached", status: 302, at: 1 })).text).toContain("HTTP 302")
    expect(checkText(parseCheck({ result: "not_reached", status: 401, at: 1 }), "passkey").text).toContain("without a passkey was refused")
    expect(isExposed(null)).toBe(false)
    expect(isExposed(parseTunnelView({ ...view, access: "passkey", check: { result: "exposed", at: 1 } }))).toBe(true)
    expect(isExposed(parseTunnelView({ ...view, access: "off", check: { result: "exposed", at: 1 } }))).toBe(true)
    expect(isExposed(parseTunnelView({ ...view, access: "totp", check: { result: "exposed", at: 1 } }))).toBe(false)
    expect(isExposed(parseTunnelView({ ...view, access: "off", check: { result: "not_reached", status: 401, at: 1 } }))).toBe(
      false,
    )
  })

  it("preview the address", () => {
    expect(previewUrl(" Coders ", "gate.example.com")).toBe("https://coders.gate.example.com")
    expect(previewUrl("", "gate.example.com")).toBe("")
    expect(previewUrl("coders", "")).toBe("")
  })
})

describe("the tunnel's API", () => {
  it("sends what the server takes", async () => {
    const seen: { input: string; method: string; body: unknown }[] = []
    const fetchFn: Fetch = async (input, init) => {
      seen.push({
        input,
        method: init?.method ?? "GET",
        body: typeof init?.body === "string" ? JSON.parse(init.body) : undefined,
      })
      if (input === "/api/tunnel/check") return jsonResponse({ result: "exposed", at: 1 })
      if (input === "/api/tunnel/discover") {
        return jsonResponse({ dashboard: "https://gate.example.com", server: "gate.example.com:2222", host_key: "k", domain: "gate.example.com", version: "0.0.36" })
      }
      return jsonResponse(view)
    }
    const api = createApi(fetchFn)
    await api.getTunnel()
    await api.discoverTunnel("gate.example.com")
    await api.saveTunnel({ kind: "intergate", dashboard: "gate.example.com", subdomain: "coders" }, "123456")
    await api.setTunnelAccess("off", "654321")
    await api.setTunnelAccess("passkey", "654322")
    await api.removeTunnel("111111")
    expect((await api.checkTunnel()).result).toBe("exposed")
    await api.newTunnelKey()
    await api.tryTunnelKey()
    await api.discardTunnelKey()
    expect(seen.map(({ method, input }) => `${method} ${input}`)).toEqual([
      "GET /api/tunnel",
      "POST /api/tunnel/discover",
      "PUT /api/tunnel",
      "POST /api/tunnel/access",
      "POST /api/tunnel/access",
      "DELETE /api/tunnel",
      "POST /api/tunnel/check",
      "POST /api/tunnel/key/next",
      "POST /api/tunnel/key/next/try",
      "DELETE /api/tunnel/key/next",
    ])
    expect(seen[1].body).toEqual({ dashboard: "gate.example.com" })
    expect(seen[2].body).toEqual({ kind: "intergate", dashboard: "gate.example.com", subdomain: "coders", code: "123456" })
    expect(seen[3].body).toEqual({ mode: "off", code: "654321" })
    expect(seen[4].body).toEqual({ mode: "passkey", code: "654322" })
    expect(seen[5].body).toEqual({ code: "111111" })
  })

  it("passes the server's refusals on", async () => {
    const api = createApi(async () =>
      jsonResponse({ error: "the server refused the new key: add it to the subdomain first", code: "key_refused" }, 409),
    )
    await expect(api.tryTunnelKey()).rejects.toMatchObject({ status: 409, code: "key_refused" })
  })
})

describe("the tunnel page's address", () => {
  it("is #/tunnel, and keeps the terminal tabs", () => {
    expect(parseRoute(TUNNEL_HREF)).toEqual({ page: "tunnel" })
    expect(parseRoute("#/tunnel/1")).toEqual({ page: "machines", sessionsFor: null })
    const tabs = [{ key: "1/work", machine: 1, session: "work" }]
    expect(follow(tabs, parseRoute(TUNNEL_HREF))).toEqual({ tabs, active: TUNNEL })
    expect(isPage(TUNNEL)).toBe(true)
  })
})

describe("the tunnel's passkeys", () => {
  const passkeys = {
    origin: "https://coders.gate.example.com",
    passkeys: [{ id: 3, name: "phone", created_at: 10, last_used_at: null }],
    can_register: true,
    unbound_minutes: 10,
    unbound_choices: [10, 60, 720],
  }

  it("are checked", () => {
    expect(parseTunnelPasskeys(passkeys)).toEqual(passkeys)
    expect(parseTunnelPasskeys({ origin: null, passkeys: [], can_register: false, unbound_minutes: 10, unbound_choices: [10, 720] }).origin).toBe(null)
    expect([10, 60, 720].map(lifetimeText)).toEqual(["10 minutes", "1 hour", "12 hours"])
    expect(() => parseTunnelPasskeys({ ...passkeys, unbound_choices: ["10"] })).toThrow(/unbound_choices/)
    // It becomes a link.
    expect(() => parseTunnelPasskeys({ ...passkeys, origin: "javascript:alert(1)" })).toThrow(/origin/)
  })
})
