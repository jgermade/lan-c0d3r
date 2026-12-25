import { expect, it } from "vitest"
import { keyBytes, type Key } from "./keys"
import { mouseReport } from "./mouse"

const press = (key: string, more: Partial<Key> = {}, application = false, mac = false) =>
  keyBytes({ key, code: "", ctrlKey: false, altKey: false, shiftKey: false, metaKey: false, altGraph: false, ...more }, application, mac)

it("sends keys as xterm does", () => {
  expect(press("ArrowUp")).toBe("\x1b[A")
  expect(press("ArrowUp", {}, true)).toBe("\x1bOA")
  expect(press("ArrowRight", { ctrlKey: true })).toBe("\x1b[1;5C")
  expect(press("Delete")).toBe("\x1b[3~")
  expect(press("F1")).toBe("\x1bOP")
  expect(press("F5", { shiftKey: true })).toBe("\x1b[15;2~")
  expect(press("Tab", { shiftKey: true })).toBe("\x1b[Z")
  expect(press("Enter")).toBe("\r")
  expect(press("Enter", { altKey: true })).toBe("\x1b\r")
  expect(press("Backspace", { altKey: true })).toBe("\x1b\x7f")
})

it("sends control codes and Alt", () => {
  expect(press("c", { ctrlKey: true })).toBe("\x03")
  expect(press(" ", { ctrlKey: true })).toBe("\0")
  expect(press("с", { ctrlKey: true, code: "KeyC" })).toBe("\x03")
  expect(press("_", { ctrlKey: true, shiftKey: true })).toBe("\x1f")
  expect(press("b", { altKey: true })).toBe("\x1bb")
})

it("leaves text and the browser's keys alone", () => {
  expect(press("a")).toBeNull()
  expect(press("Backspace")).toBeNull()
  expect(press("C", { ctrlKey: true, shiftKey: true })).toBeNull()
  expect(press("v", { metaKey: true })).toBeNull()
  // AltGr, and Option on a Mac, type characters.
  expect(press("€", { ctrlKey: true, altKey: true, altGraph: true })).toBeNull()
  expect(press("@", { altKey: true }, false, true)).toBeNull()
  expect(press("ArrowLeft", { altKey: true }, false, true)).toBe("\x1bb")
  expect(press("Shift", { shiftKey: true })).toBeNull()
})

it("reports the mouse as it was asked", () => {
  const event = { action: "press", button: 0, col: 4, row: 2, shift: false, alt: false, ctrl: false } as const
  expect(mouseReport({ mouse: "none", sgrMouse: true }, event)).toBeNull()
  expect(mouseReport({ mouse: "drag", sgrMouse: true }, event)).toBe("\x1b[<0;5;3M")
  expect(mouseReport({ mouse: "drag", sgrMouse: true }, { ...event, action: "release" })).toBe("\x1b[<0;5;3m")
  expect(mouseReport({ mouse: "drag", sgrMouse: true }, { ...event, action: "move", ctrl: true })).toBe("\x1b[<48;5;3M")
  expect(mouseReport({ mouse: "button", sgrMouse: true }, { ...event, action: "move" })).toBeNull()
  expect(mouseReport({ mouse: "any", sgrMouse: true }, { ...event, action: "move", button: 3 })).toBe("\x1b[<35;5;3M")
  expect(mouseReport({ mouse: "button", sgrMouse: false }, event)).toEqual(new Uint8Array([27, 91, 77, 32, 37, 35]))
  expect(mouseReport({ mouse: "button", sgrMouse: false }, { ...event, col: 300 })).toBeNull()
})
