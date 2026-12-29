import { describe, expect, it } from "vitest"
import { ApiError, createApi, errorFrom, type Fetch } from "./api"
import {
  clockSkew,
  clockWarning,
  currentBinding,
  deviceName,
  groupSecret,
  isSetupHash,
  lockoutText,
  normalizeCode,
  parseAuthState,
  parseDeviceList,
  parseEnrollment,
  setupToken,
  span,
} from "./auth"

const device = { id: 2, name: "Safari on iPhone", via: "lan", created_at: 10, last_seen_at: 20, passkey: false, bound: false }
const state = {
  state: "signed_in",
  server_time: 1000,
  via: "lan",
  totp_required: true,
  device,
  enrolling: false,
  locked_until: null,
  passkey: false,
  code: true,
}
const enrollment = {
  secret: "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ",
  uri: "otpauth://totp/lan-c0d3r:pi?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ&issuer=lan-c0d3r",
  issuer: "lan-c0d3r",
  digits: 6,
  period: 30,
  expires_at: 4600,
}
const TOKEN = "ab".repeat(32)

const jsonResponse = (body: unknown, status = 200) =>
  new Response(body === undefined ? null : JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  })

describe("this browser's session", () => {
  it("says whether it is bound to the device", () => {
    const others = [{ ...device, id: 1, passkey: true, bound: true }]
    const binding = (changes: object) =>
      currentBinding(parseDeviceList({ devices: [...others, { ...device, ...changes }], current: 2 }))
    expect(binding({ passkey: true, bound: true })).toBe("bound")
    expect(binding({ passkey: true })).toBe("unbound")
    expect(binding({})).toBe("code")
    expect(currentBinding(parseDeviceList({ devices: others, current: null }))).toBe(null)
  })
})

describe("the access state", () => {
  it("is read as the server sends it", () => {
    expect(parseAuthState(state)).toEqual(state)
    expect(parseAuthState({ ...state, state: "setup", device: null, enrolling: true, locked_until: 99 }).locked_until).toBe(99)
  })

  it("is refused when odd", () => {
    expect(() => parseAuthState({ ...state, state: "admin" })).toThrow(/state/)
    expect(() => parseAuthState({ ...state, device: { ...device, via: "wifi" } })).toThrow(/via/)
    expect(() => parseAuthState({ ...state, server_time: "now" })).toThrow(/server_time/)
    expect(() => parseEnrollment({ ...enrollment, uri: "https://evil.example" })).toThrow(/otpauth/)
    expect(parseDeviceList({ devices: [device], current: 2 })).toEqual({ devices: [device], current: 2 })
    expect(() => parseDeviceList({ devices: {}, current: 2 })).toThrow(/list/)
  })
})

describe("setup links", () => {
  it("carry a 64-digit hex token in the hash", () => {
    expect(setupToken(`#/setup/${TOKEN}`)).toBe(TOKEN)
    for (const hash of ["", "#/", `#/setup/${TOKEN}0`, "#/setup/xyz", `#/setup/${TOKEN}/x`, `#/m/1#/setup/${TOKEN}`]) {
      expect(setupToken(hash), hash).toBeNull()
    }
    expect(isSetupHash("#/setup/xyz")).toBe(true)
    expect(isSetupHash("#/devices")).toBe(false)
  })
})

describe("codes", () => {
  it("are six digits, typed loosely", () => {
    expect(normalizeCode("123456")).toBe("123456")
    expect(normalizeCode(" 123 456 ")).toBe("123456")
    expect(normalizeCode("123-456")).toBe("123456")
    for (const bad of ["", "12345", "1234567", "12345a", "١٢٣٤٥٦"]) expect(normalizeCode(bad), bad).toBeNull()
  })

  it("lock out with a countdown", () => {
    expect(lockoutText(null, 100)).toBeNull()
    expect(lockoutText(100, 100)).toBeNull()
    expect(lockoutText(130, 100)).toBe("Too many wrong codes. Codes are checked again in 30\u00a0s.")
    expect(lockoutText(100 + 3600, 100)).toMatch(/in 1\u00a0h\.$/)
  })

  it("come with the secret in groups of four", () => {
    expect(groupSecret("ABCDEFGHIJ")).toBe("ABCD EFGH IJ")
    expect(groupSecret("ABCD")).toBe("ABCD")
  })
})

describe("the gateway's clock", () => {
  it("is compared with this one", () => {
    expect(clockSkew(1000, 990_400)).toBe(10)
    expect(clockSkew(1000, 1_100_000)).toBe(-100)
    expect(clockWarning(30)).toBeNull()
    expect(clockWarning(-30)).toBeNull()
    expect(clockWarning(31)).toMatch(/31\u00a0s ahead of/)
    expect(clockWarning(-3600 * 24 * 365)).toMatch(/days behind/)
  })

  it("spans read naturally, and stay on one line", () => {
    const plain = (seconds: number) => span(seconds).replace(/\u00a0/g, " ")
    expect(plain(0)).toBe("0 s")
    expect(plain(59)).toBe("59 s")
    expect(plain(90)).toBe("2 min")
    expect(plain(3600 + 300)).toBe("1 h 5 min")
    expect(plain(3600 * 72)).toBe("3 days")
    expect(span(3600 + 300)).not.toContain(" ")
  })
})

describe("device names", () => {
  it("come from the user agent", () => {
    const agents: [string, string][] = [
      ["Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1", "Safari on iPhone"],
      ["Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0 Safari/537.36", "Chrome on Mac"],
      ["Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0", "Firefox on Linux"],
      ["Mozilla/5.0 (Linux; Android 15) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0 Mobile Safari/537.36", "Chrome on Android"],
      ["Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0 Safari/537.36 Edg/140.0", "Edge on Windows"],
      ["Mozilla/5.0 (iPad; CPU OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) CriOS/140.0 Mobile/15E148 Safari/604.1", "Chrome on iPad"],
      ["curl/8.0", "Browser"],
    ]
    for (const [agent, name] of agents) expect(deviceName(agent), agent).toBe(name)
  })
})

describe("the API's sign-in calls", () => {
  it("send what the server takes", async () => {
    const seen: { input: string; method: string; body: unknown }[] = []
    const answers: Record<string, unknown> = {
      "GET /api/auth": state,
      "POST /api/auth/setup/claim": enrollment,
      "GET /api/auth/setup": enrollment,
      "POST /api/auth/setup/confirm": { device },
      "POST /api/auth/sign-in": { device },
      "POST /api/auth/sign-out": undefined,
      "GET /api/devices": { devices: [device], current: 2 },
      "POST /api/devices/2/revoke": undefined,
      "POST /api/totp/replace": enrollment,
      "GET /api/totp/replace": enrollment,
      "POST /api/totp/replace/confirm": undefined,
    }
    const fetchFn: Fetch = async (input, init) => {
      const method = init?.method ?? "GET"
      seen.push({ input, method, body: typeof init?.body === "string" ? JSON.parse(init.body) : undefined })
      const key = `${method} ${input}`
      if (!(key in answers)) return jsonResponse({ error: "not found" }, 404)
      const answer = answers[key]
      return answer === undefined ? new Response(null, { status: 204 }) : jsonResponse(answer)
    }
    const api = createApi(fetchFn)
    expect((await api.authState()).device?.name).toBe("Safari on iPhone")
    expect((await api.claimSetup(TOKEN)).digits).toBe(6)
    expect((await api.setupEnrollment()).period).toBe(30)
    expect((await api.confirmSetup("123456", "phone")).id).toBe(2)
    expect((await api.signIn("654321", "laptop")).id).toBe(2)
    await api.signOut()
    expect((await api.listDevices()).current).toBe(2)
    await api.revokeDevice(2, "111111")
    expect((await api.startReplace("222222")).secret).toBe(enrollment.secret)
    expect((await api.replaceEnrollment()).secret).toBe(enrollment.secret)
    await api.confirmReplace("333333")
    expect(seen.map(({ method, input, body }) => [method, input, body])).toEqual([
      ["GET", "/api/auth", undefined],
      ["POST", "/api/auth/setup/claim", { token: TOKEN }],
      ["GET", "/api/auth/setup", undefined],
      ["POST", "/api/auth/setup/confirm", { code: "123456", device: "phone" }],
      ["POST", "/api/auth/sign-in", { code: "654321", device: "laptop" }],
      ["POST", "/api/auth/sign-out", undefined],
      ["GET", "/api/devices", undefined],
      ["POST", "/api/devices/2/revoke", { code: "111111" }],
      ["POST", "/api/totp/replace", { code: "222222" }],
      ["GET", "/api/totp/replace", undefined],
      ["POST", "/api/totp/replace/confirm", { code: "333333" }],
    ])
  })

  it("carry the lockout in errors", () => {
    const error = errorFrom(422, { error: "wrong code", code: "wrong_code", field: "code", locked_until: 1234 })
    expect(error).toBeInstanceOf(ApiError)
    expect([error.code, error.field, error.lockedUntil]).toEqual(["wrong_code", "code", 1234])
    expect(errorFrom(422, { error: "wrong code", code: "wrong_code", locked_until: null }).lockedUntil).toBeNull()
  })

  it("tell listeners when a request finds this browser signed out", async () => {
    let status = 401
    let code = "signed_out"
    const api = createApi(async () => jsonResponse({ error: "sign in first", code }, status))
    let calls = 0
    const stop = api.onSignedOut(() => {
      calls += 1
    })
    await expect(api.listMachines()).rejects.toThrow("sign in first")
    code = "setup_required"
    await expect(api.listProfiles()).rejects.toThrow()
    expect(calls).toBe(2)
    // Other failures are not a sign-out.
    code = "wrong_code"
    await expect(api.signIn("000000", "x")).rejects.toThrow()
    status = 403
    code = "signed_out"
    await expect(api.listMachines()).rejects.toThrow()
    expect(calls).toBe(2)
    stop()
    status = 401
    await expect(api.listMachines()).rejects.toThrow()
    expect(calls).toBe(2)
  })
})
