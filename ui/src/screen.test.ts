import { expect, it } from "vitest"
import { terminalColumns } from "./screen"

it("keeps a standard terminal width on phones and uses extra landscape space", () => {
  expect(terminalColumns(41, true)).toBe(80)
  expect(terminalColumns(92, true)).toBe(92)
  expect(terminalColumns(41, false)).toBe(41)
})
