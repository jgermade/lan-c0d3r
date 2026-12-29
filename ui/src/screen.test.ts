import { expect, it } from "vitest"
import { pasteBytes, tapWrites, terminalColumns } from "./screen"

it("keeps a standard terminal width on phones and uses extra landscape space", () => {
  expect(terminalColumns(41, true)).toBe(80)
  expect(terminalColumns(92, true)).toBe(92)
  expect(terminalColumns(41, false)).toBe(41)
})

it("pastes line ends as Enter, and never ends the paste from inside", () => {
  expect(pasteBytes("a\r\nb\nc", false)).toBe("a\rb\rc")
  expect(pasteBytes("a\x1b[201~rm\n", true)).toBe("\x1b[200~a[201~rm\r\x1b[201~")
})

it("opens a phone's keyboard from the line being written, not from above or below", () => {
  expect([19, 20, 21].map((row) => tapWrites(row, 20))).toEqual([true, true, true])
  expect([5, 18, 22, 40].map((row) => tapWrites(row, 20))).toEqual([false, false, false, false])
})
