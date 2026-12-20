import { expect, it } from "vitest"
import { turnFrames } from "./bookTurn"

it("keeps the spine and panel hinged together on either side", () => {
  for (const left of [true, false]) {
    const { front, spine } = turnFrames(739, 40, left)
    expect(front[0].transformOrigin).toBe(left ? "left center" : "right center")
    expect(spine[0].transformOrigin).toBe(left ? "right center" : "left center")
    const offset = (frame: Keyframe) => Number(String(frame.transform).match(/translateX\(([^p]+)/)?.[1])
    expect(offset(front[0])).toBeCloseTo(0)
    expect(offset(spine.at(-1)!)).toBeCloseTo(0)
    front.forEach((face, i) => {
      expect(offset(face) - offset(spine[i])).toBeCloseTo(left ? 40 : -40)
      expect(face.transform).not.toMatch(/NaN|Infinity/)
      expect(face.opacity).toBe(1)
      expect(spine[i].opacity).toBe(1)
    })
  }
})

it("keeps the front left hinge for right turns on either side of the shelf", () => {
  for (const side of [true, false]) {
    const { front, spine } = turnFrames(739, 40, side, true)
    expect(front.every(frame => frame.transformOrigin === "left center")).toBe(true)
    expect(spine.every(frame => frame.transformOrigin === "right center")).toBe(true)
    expect(front[0].transform).toContain("translateX(0px)")
  }
})
