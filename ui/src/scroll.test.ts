import { expect, it } from "vitest"
import { arrowKeys, Steps, Swipe, wheelPixels, wheelReports } from "./scroll"

it("reads the wheel in every unit", () => {
  expect(wheelPixels({ deltaY: -100, deltaMode: 0 }, 17, 400)).toBe(-100)
  expect(wheelPixels({ deltaY: 3, deltaMode: 1 }, 17, 400)).toBe(51)
  expect(wheelPixels({ deltaY: 1, deltaMode: 2 }, 17, 400)).toBe(400)
})

it("adds small movements up to whole steps", () => {
  const steps = new Steps()
  expect([steps.take(-10, 17, 9), steps.take(-10, 17, 9), steps.take(-14, 17, 9)]).toEqual([-0, -1, -1])
  expect(steps.take(16, 17, 9)).toBe(0)
  expect(steps.take(5000, 17, 9)).toBe(9)
})

it("passes the scroll on to a program", () => {
  expect(arrowKeys(-2, false)).toBe("\x1b[A\x1b[A")
  expect(arrowKeys(1, true)).toBe("\x1bOB")
  expect(wheelReports(-1, 0, 4)).toBe("\x1b[<64;1;5M")
  expect(wheelReports(2, 9, 0)).toBe("\x1b[<65;10;1M".repeat(2))
})

it("knows how fast a finger left", () => {
  const swipe = new Swipe()
  for (let i = 0; i <= 10; i++) swipe.move(i * 10, i * 20)
  expect(swipe.speed(110)).toBeCloseTo(2)
  expect(swipe.speed(400)).toBe(0)
  expect(new Swipe().speed(0)).toBe(0)
})
