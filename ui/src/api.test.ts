import { describe, expect, it } from "vitest"
import { fetchHealth, parseHealth } from "./api"

const jsonResponse = (body: unknown, status = 200) =>
  new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } })

describe("parseHealth", () => {
  it("accepts a well-formed response", () => {
    expect(parseHealth({ status: "ok", version: "0.1.0" })).toEqual({ status: "ok", version: "0.1.0" })
  })

  it("rejects values that are not objects", () => {
    expect(() => parseHealth(null)).toThrow(/not a JSON object/)
    expect(() => parseHealth("ok")).toThrow(/not a JSON object/)
  })

  it("rejects missing or mistyped fields", () => {
    expect(() => parseHealth({ status: "ok" })).toThrow(/missing status or version/)
    expect(() => parseHealth({ status: 1, version: "0.1.0" })).toThrow(/missing status or version/)
  })
})

describe("fetchHealth", () => {
  it("asks for JSON at /api/health", async () => {
    let seen: { input: string; accept: string | null } | undefined
    const health = await fetchHealth(async (input, init) => {
      seen = { input, accept: new Headers(init?.headers).get("accept") }
      return jsonResponse({ status: "ok", version: "0.1.0" })
    })
    expect(seen).toEqual({ input: "/api/health", accept: "application/json" })
    expect(health.version).toBe("0.1.0")
  })

  it("fails on an HTTP error", async () => {
    await expect(fetchHealth(async () => jsonResponse({}, 503))).rejects.toThrow(/HTTP 503/)
  })
})
