import { expect, it } from "vitest"
import { keyboardOpen } from "./touchKeyboard"
import { TOUCH_KEYS, touchKeyBytes, withCtrl } from "./touchKeys"

const bytes = (id: string, application = false, held = false) =>
  touchKeyBytes(TOUCH_KEYS.find((key) => key.id === id)!, application, held)

it("sends cursor keys for the terminal's mode, and with Ctrl", () => {
  expect(bytes("up")).toBe("\x1b[A")
  expect(bytes("up", true)).toBe("\x1bOA")
  expect(bytes("left", true, true)).toBe("\x1b[1;5D")
  expect(bytes("ctrl-c", true, true)).toBe("\x03")
  expect(bytes("ctrl-b")).toBe("\x02")
  expect(new Set(TOUCH_KEYS.map((key) => key.id)).size).toBe(TOUCH_KEYS.length)
})

it("turns a typed character into its control code", () => {
  expect(["c", "C", "[", " ", "?"].map(withCtrl)).toEqual(["\x03", "\x03", "\x1b", "\0", "\x7f"])
  expect(["1", "ñ", "ls", "\r", ""].map(withCtrl)).toEqual(["1", "ñ", "ls", "\r", ""])
})

it("tells a keyboard from browser bars and from zoom", () => {
  expect(keyboardOpen(800, { height: 460, offsetTop: 0, scale: 1 })).toBe(true)
  expect(keyboardOpen(800, { height: 740, offsetTop: 0, scale: 1 })).toBe(false)
  expect(keyboardOpen(800, { height: 400, offsetTop: 0, scale: 2 })).toBe(false)
})
