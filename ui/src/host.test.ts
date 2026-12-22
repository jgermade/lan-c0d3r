import { expect, it } from "vitest"


import { nearestSample, trace, traffic } from "./host"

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
