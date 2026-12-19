import { expect, it } from "vitest"
import { parseHost, parseMachine } from "./api"
import { machineJson } from "./fixtures"
import { hostTarget, trace } from "./host"

it("matches the local IP instead of a similarly named remote machine", () => {
  const host = parseHost({
    hostname: "gateway", os: "Linux", arch: "arm64", kernel: null, uptime: null, cores: 1,
    core_usage: [{ id: 0, usage: 0 }], cpu: 0, temperature: null, memory: null,
    interfaces: [{ name: "eth0", addresses: ["192.0.2.3", "::1"], mac: null, state: "up", received: 0, sent: 0 }],
  })
  expect(host.core_usage[0].usage).toBe(0)
  const other = parseMachine(machineJson({ name: "gateway" }))
  const local = parseMachine(machineJson({ host: "192.0.2.3" }))
  expect(hostTarget([other], host)).toBeNull()
  expect(hostTarget([other, local], host)).toBe(local)
})

it("leaves gaps in the history and renders zero usage", () => {
  const history = [0, 5, null, 15, 20].map((cpu, i) => ({ cpu, memory: null, temperature: null, age: 20 - i * 5 }))
  expect(trace(history, "cpu")).toBe("M280 100h0L285 95M295 85h0L300 80")
  expect(trace(history, "temperature")).toBe("")
})
