import { expect, it } from "vitest"
import { hingeLeft, turnFrames } from "./bookTurn"

it("keeps the spine and panel hinged together on either side", () => {
  for (const left of [true, false]) {
    const { front, spine } = turnFrames(739, 40, left)
    expect(front[0].transformOrigin).toBe(left ? "left center" : "right center")
    expect(spine[0].transformOrigin).toBe(left ? "right center" : "left center")
    const offset = (frame: Keyframe) => Number(String(frame.transform).match(/translateX\(([^p]+)/)?.[1])
    expect(offset(front[0])).toBeCloseTo(0)
    expect(offset(spine.at(-1)!)).toBeCloseTo(0)
    front.forEach((face, i) => {
      const separation = (offset(face) - offset(spine[i])) * (left ? 1 : -1)
      expect(separation).toBeGreaterThanOrEqual(31)
      expect(separation).toBeLessThanOrEqual(40)
      if (i === 16) expect(separation).toBeLessThan(33)
      expect(face.transform).not.toMatch(/NaN|Infinity/)
      expect(face.opacity).toBe(1)
      expect(spine[i].opacity).toBe(1)
    })
  }
})

it("reverses the hinge for right turns because opening plays backwards", () => {
  for (const left of [true, false]) {
    expect(hingeLeft(left, true, false)).toBe(left)
    expect(hingeLeft(left, false, false)).toBe(left)
    expect(hingeLeft(left, true, true)).toBe(false)
    expect(hingeLeft(left, false, true)).toBe(true)
  }
})
