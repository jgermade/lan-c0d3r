import { expect, it } from "vitest"
import { turnFrames, seamCorners, seamFrames } from "./bookTurn"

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

it("draws inside seam triangles beneath the spine and front, mirrored and absent at rest", () => {
  const left = { left: 100, top: 50, width: 739, height: 800, radius: 14, front: true, onLeft: true, edgeColor: "#111827" }
  const side = { ...left, width: 40, front: false }
  const turn = { before: left, after: side }
  expect(seamCorners(turn, 0)).toEqual([])
  expect(seamCorners(turn, 1)).toEqual([])
  const right = { before: { ...left, onLeft: false }, after: { ...side, onLeft: false } }
  for (let i = 1; i < 32; i++) {
    const p = i / 32
    const [top, bottom] = seamCorners(turn, p)
    const [mirror] = seamCorners(right, p)
    expect(top).toHaveLength(3)
    expect(top.flat().every(Number.isFinite)).toBe(true)
    const width = 739 * (1 - p) + 40 * p
    for (let v = 0; v < 3; v++) {
      expect(top[v][0] + mirror[v][0]).toBeCloseTo(200 + width)
      expect(top[v][1]).toBeCloseTo(mirror[v][1])
      expect(top[v][1] + bottom[v][1]).toBeCloseTo(900)
    }
    expect(top[0][0]).toBeLessThan(top[1][0])
    expect(top[2][0]).toBeGreaterThan(top[1][0])
    expect(top[1][1]).toBeGreaterThan(50)
    expect(top[2][0] - top[1][0]).toBeLessThanOrEqual(14 * 1.4 + .001)
    expect(seamCorners(right, p, true)).toEqual(seamCorners(turn, p))
    expect(seamCorners({ before: side, after: left }, 1 - p)).toEqual(seamCorners(turn, p))
  }
  const frames = seamFrames(turn)
  expect(frames).toHaveLength(33)
  expect(frames[0].backgroundImage).toBe("none")
  expect(frames.at(-1)?.backgroundImage).toBe("none")
  const img = decodeURIComponent(String(frames[16].backgroundImage))
  expect(img).toContain('fill="#111827"')
  expect(img).toContain('viewBox="0 0 389.5 800"')
  expect(seamFrames({ before: { ...left, left: 400, top: 200 }, after: { ...side, left: 500, top: 250 } })).toEqual(frames)
})
