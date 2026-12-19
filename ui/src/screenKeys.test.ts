import { expect, it, vi } from "vitest"
import { sendChord, shortcuts, specialKeys, typeText } from "./screenKeys"

it("releases shortcut modifiers in reverse order", () => {
  const sendKey = vi.fn()
  sendChord({ sendKey }, shortcuts(false).find(item => item.label === "Ctrl+Alt+Del")!.keys)
  expect(sendKey.mock.calls).toEqual([
    [0xffe3, "ControlLeft", true], [0xffe9, "AltLeft", true], [0xffff, "Delete", true],
    [0xffff, "Delete", false], [0xffe9, "AltLeft", false], [0xffe3, "ControlLeft", false],
  ])
})

it("offers the remote platform's switcher and sends F8 from the menu", () => {
  expect(shortcuts(true).find(item => item.label === "⌘+Tab")?.keys[0].code).toBe("MetaLeft")
  expect(shortcuts(false).find(item => item.label === "Alt+Tab")?.keys[0].code).toBe("AltLeft")
  expect(specialKeys.find(k => k.code === "F8")?.sym).toBe(0xffc5)
})

it("sends text as character symbols without scancodes or implicit Enter", () => {
  const sendKey = vi.fn()
  typeText({ sendKey }, "ñ@€文\r\n")
  expect(sendKey.mock.calls).toEqual([[0xf1, ""], [64, ""], [0x20ac, ""], [0x01006587, ""]])
})
