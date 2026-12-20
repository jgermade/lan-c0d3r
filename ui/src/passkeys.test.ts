import { expect, it } from "vitest"
import { passkeyProblem } from "./passkeys"

it("explains the prerequisites for browser passkey support", () => {
  for (const host of ["192.168.1.1", "[::1]"]) expect(passkeyProblem(host, true, true)).toContain("DNS")
  expect(passkeyProblem("gw.example", false, true)).toContain("trusted")
  expect(passkeyProblem("gw.example", true, false)).toContain("browser")
  expect(passkeyProblem("gw.example", true, true)).toBe("")
})
