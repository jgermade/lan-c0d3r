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

it("fills only the leading front corners during the turn, mirroring the wedges with the hinge", () => {
  const left = turnFrames(739, 40, true).backing
  const right = turnFrames(739, 40, false).backing
  const mirroredRight = turnFrames(739, 40, false, true).backing
  expect(left).toHaveLength(33)
  expect(left[0].backgroundImage).toBe("none")
  expect(left.at(-1)?.backgroundImage).toBe("none")
  expect(mirroredRight).toEqual(left)
  const polygons = (frame: Keyframe) => {
    const svg = decodeURIComponent(String(frame.backgroundImage).split(",")[1].slice(0, -2))
    return [...svg.matchAll(/points="([^"]+)"/g)].map(match => match[1].split(" ").map(point => point.split(",").map(Number)))
  }
  for (let i = 1; i < 32; i++) {
    const a = polygons(left[i]), b = polygons(right[i])
    expect(a.map(triangle => triangle.length)).toEqual([3, 3])
    expect(a.flat(2).every(value => Number.isFinite(value) && value >= 0 && value <= 1000)).toBe(true)
    for (let triangle = 0; triangle < 2; triangle++) {
      for (let vertex = 0; vertex < 3; vertex++) {
        expect(a[triangle][vertex][0] + b[triangle][vertex][0]).toBeCloseTo(1000)
        expect(a[triangle][vertex][1]).toBeCloseTo(b[triangle][vertex][1])
      }
    }
    expect(a[0][1][1]).toBe(0)
    expect(a[1][1][1]).toBe(1000)
    expect(a[0][1][0]).toBeLessThanOrEqual(1000)
    const groupWidth = 739 * (1 - i / 32) + 40 * i / 32
    expect(a[0][1][0] - a[0][0][0]).toBeLessThanOrEqual(1000 * 40 / groupWidth + .002)
    expect(a[0][2][1] + a[1][2][1]).toBeCloseTo(1000)
  }
  expect(decodeURIComponent(String(turnFrames(739, 40, true, false, "rgba(15, 23, 42, 0.44)").backing[16].backgroundImage))).toContain('fill="rgba(15, 23, 42, 0.44)"')
})
