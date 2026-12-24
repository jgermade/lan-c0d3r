import { afterEach, expect, it, vi } from "vitest"
import { passkeyProblem, passkeySignIn, promptError, registerPasskey } from "./passkeys"

afterEach(() => { vi.unstubAllGlobals() })

it("explains the prerequisites for browser passkey support", () => {
  for (const host of ["192.168.1.1", "[::1]"]) expect(passkeyProblem(host, true, true)).toContain("DNS")
  expect(passkeyProblem("gw.example", false, true)).toContain("trusted")
  expect(passkeyProblem("gw.example", true, false)).toContain("browser")
  expect(passkeyProblem("gw.example", true, true)).toBe("")
})

it("registers with the gateway's unmodified hostname label and user handle", async () => {
  const options = {
    challenge: "Y2hhbGxlbmdl",
    rp: { id: "gw.example", name: "lan-c0d3r" },
    user: { id: "Y29kZXI", name: "c0d3r:pi-zero", displayName: "c0d3r:pi-zero" },
    pubKeyCredParams: [{ alg: -7, type: "public-key" }],
  } satisfies PublicKeyCredentialCreationOptionsJSON
  const parse = vi.fn((value: PublicKeyCredentialCreationOptionsJSON) => value)
  const response = { id: "credential" }
  class Credential {
    static parseCreationOptionsFromJSON = parse
    toJSON() { return response }
  }
  const create = vi.fn(async () => new Credential())
  vi.stubGlobal("PublicKeyCredential", Credential)
  vi.stubGlobal("navigator", { credentials: { create } })

  expect(await registerPasskey(options)).toEqual(response)
  expect(parse).toHaveBeenCalledWith(options)
  expect(create).toHaveBeenCalledWith({ publicKey: options })
})

it("signs in with the passkey the browser picks", async () => {
  const options = { challenge: "Y2hhbGxlbmdl", rpId: "gw.example" }
  const response = { id: "credential" }
  class Credential {
    static parseRequestOptionsFromJSON = (value: unknown) => value
    toJSON() { return response }
  }
  const get = vi.fn(async () => new Credential())
  vi.stubGlobal("PublicKeyCredential", Credential)
  vi.stubGlobal("navigator", { credentials: { get }, userAgent: "iPhone Safari/605" })
  const signIn = vi.fn()

  await passkeySignIn({ beginPasskeySignIn: async () => ({ publicKey: options }), passkeySignIn: signIn })
  expect(get).toHaveBeenCalledWith({ publicKey: options, signal: undefined })
  expect(signIn).toHaveBeenCalledWith("Safari on iPhone", response)
})

it("says what a refused prompt means", () => {
  expect(promptError(new DOMException("x", "NotAllowedError"))).toContain("cancelled")
  expect(promptError(new Error("no such passkey"))).toBe("no such passkey")
})
