import { expect, it } from "vitest"
import { passkeyProblem, passkeyUser } from "./passkeys"

it("explains the prerequisites for browser passkey support", () => {
  for (const host of ["192.168.1.1", "[::1]"]) expect(passkeyProblem(host, true, true)).toContain("DNS")
  expect(passkeyProblem("gw.example", false, true)).toContain("trusted")
  expect(passkeyProblem("gw.example", true, false)).toContain("browser")
  expect(passkeyProblem("gw.example", true, true)).toBe("")
})

it("labels the passkey without changing the user handle", () => {
  const user = { id: "Y29kZXI", name: "host", displayName: "Host" }
  expect(passkeyUser(user, " dev+home@example.org ")).toEqual({
    id: user.id, name: "c0d3r:dev+home@example.org", displayName: "c0d3r:dev+home@example.org",
  })
})
