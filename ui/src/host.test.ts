import { expect, it } from "vitest"
import { parseHost, parseMachine } from "./api"
import { machineJson } from "./fixtures"
import { nearestSample, hostName, hostTarget, trace, traffic } from "./host"

it("scales both directions to the same peak and preserves missing samples", () => {
  const link = traffic({
    name: "eth0", addresses: [], mac: null, state: "up", received: 3000, sent: 2000,
    history: [{ age: 5, rx: 1000, tx: 500 }, { age: 0, rx: 0, tx: null }],
  })
  expect(link.inbound).toBe("M295 0h0L300 100")
  expect(link.outbound).toBe("M295 50h0")
  expect(link.rx).toBe(0)
  expect(link.tx).toBeNull()
})

it("only opens host terminals through literal loopback addresses", () => {
  const host = parseHost({
    hostname: "gateway", os: "Linux", arch: "arm64", kernel: null, uptime: null, cores: 1,
    core_usage: [{ id: 0, usage: 0 }], cpu: 0, temperature: null, memory: null,
    interfaces: [{ name: "eth0", addresses: ["192.0.2.3", "::1"], mac: null, state: "up", received: 0, sent: 0 }],
  })
  expect(host.core_usage[0].usage).toBe(0)
  const other = parseMachine(machineJson({ name: "gateway" }))
  const lan = parseMachine(machineJson({ host: host.interfaces[0].addresses[0] }))
  const dns = parseMachine(machineJson({ host: "localhost" }))
  expect(hostTarget([other, lan, dns])).toBeNull()
  for (const address of ["127.0.0.1", "::1"]) {
    const local = parseMachine(machineJson({ host: address }))
    expect(hostTarget([other, lan, local])).toBe(local)
  }
})

it("suggests a valid, unused registration name for the gateway", () => {
  expect(hostName("RPI02W.local", [])).toBe("rpi02w")
  expect(hostName(null, [])).toBe("host")
  expect(hostName("My_PI", [{ name: "my-pi" }])).toBe("my-pi-2")
  expect(hostName("x".repeat(45), [{ name: "x".repeat(32) }])).toHaveLength(32)
})

it("leaves gaps in the history and renders zero usage", () => {
  const history = [0, 5, null, 15, 20].map((cpu, i) => ({ cpu, memory: null, temperature: null, age: 20 - i * 5 }))
  expect(trace(history, "cpu")).toBe("M280 100h0L285 95M295 85h0L300 80")
  expect(trace(history, "temperature")).toBe("")
})

it("selects nearby historical samples including zero and skips gaps", () => {
  const history = [{ age: 30, cpu: 45 }, { age: 5, cpu: 0 }, { age: 0, cpu: null }]
  expect(nearestSample(history, 4)?.cpu).toBe(0)
  expect(nearestSample(history, 1)?.cpu).toBeNull()
  expect(nearestSample(history, 20)).toBeNull()
  expect(nearestSample([], 0)).toBeNull()
})
