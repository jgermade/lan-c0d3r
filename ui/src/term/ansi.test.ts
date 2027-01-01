import { describe, expect, it } from "vitest"
import { submittedPrompt, paletteColor, parseRows, splitCells } from "./ansi"

const theme = { foreground: "#fff", background: "#000" }
const parse = (...rows: string[]) => parseRows(rows, theme)

describe("rows from tmux", () => {
  it("recognizes submitted Claude prompts across styles, excluding input and ordinary text", () => {
    const prompt = "\x1b[38;5;248m\x1b[48;5;236m❯ \x1b[38;5;231mOpen PR"
    expect(parse(prompt, "answer", "❯   ", "\x1b[0m❯ draft").map(row => submittedPrompt(row, "claude", true)))
      .toEqual([true, false, false, false])
  })
  it("distinguishes Codex history from its composer and other programs", () => {
    const rows = parse("\x1b[1;2m› \x1b[0mOpen PR", "\x1b[1m›\x1b[0m draft",
      "\x1b[2m• \x1b[0mAnswer", "› quoted", "\x1b[1;2m› \x1b[0m")
    expect(rows.map(row => submittedPrompt(row, "codex", true))).toEqual([true, false, false, false, false])
    expect(submittedPrompt(rows[0], "shell", true)).toBe(false)
    expect(submittedPrompt(rows[0], "claude", true)).toBe(false)
  })
  it("only pins coloured Antigravity messages above the live screen", () => {
    const rows = parse("\x1b[34m> /remote-control\x1b[0m", "> quote", "\x1b[34m> ", "  > nested")
    expect(rows.map(row => submittedPrompt(row, "agy", true))).toEqual([true, false, false, false])
    expect(submittedPrompt(rows[0], "agy", false)).toBe(false)
    expect(submittedPrompt(rows[0], "shell", true)).toBe(false)
  })
  it("reads colours and attributes, which go on in the next row", () => {
    const [first, second] = parse("a\x1b[31mb\x1b[1mc", "d\x1b[0me")
    expect(first.map(({ text, fg, bold }) => [text, fg, bold])).toEqual([
      ["a", null, false], ["b", paletteColor(1), false], ["c", paletteColor(9), true],
    ])
    expect(second.map(({ text, fg }) => [text, fg])).toEqual([["d", paletteColor(9)], ["e", null]])
  })
  it("reads every form of colour", () => {
    const fg = (codes: string) => parse(`\x1b[${codes}mx`)[0][0].fg
    expect(fg("97")).toBe(paletteColor(15))
    expect(fg("38;5;196")).toBe("rgb(255,0,0)")
    expect(fg("38;5;232")).toBe("rgb(8,8,8)")
    expect(fg("38;2;1;2;3")).toBe("rgb(1,2,3)")
    expect(fg("38:2::1:2:3")).toBe("rgb(1,2,3)")
    expect(fg("38;2;1;2;999")).toBeNull()
    expect(parse("\x1b[58;5;3;32mx")[0][0].fg).toBe(paletteColor(2))
  })
  it("swaps colours, and hides text", () => {
    expect(parse("\x1b[7mx")[0][0]).toMatchObject({ fg: "#000", bg: "#fff" })
    expect(parse("\x1b[8mx")[0][0].fg).toBe("transparent")
    expect(parse("\x1b[4:3mx\x1b[4:0my")[0].map((p) => p.underline)).toEqual([true, false])
  })
  it("draws lines and leaves out every other sequence", () => {
    expect(parse("\x0elqk\x0f lqk")[0].map((p) => p.text)).toEqual(["┌─┐", " lqk"])
    expect(parse("\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\")[0].map((p) => p.text).join("")).toBe("link")
    expect(parse("a\x1b[2Kb\x07c")[0].map((p) => p.text).join("")).toBe("abc")
  })
  it("drops spaces at the end unless they have a colour", () => {
    expect(parse("ab   ")[0].map((p) => p.text)).toEqual(["ab"])
    expect(parse("     ")[0]).toEqual([])
    expect(parse("\x1b[44mab   \x1b[0m  ")[0].map((p) => p.text)).toEqual(["ab   "])
  })
  it("gives a box to what may not fit the grid", () => {
    expect(splitCells("añ│ ⏺ ok 日👍🏽")).toEqual([
      { text: "añ│ ", cells: 0 }, { text: "⏺", cells: 1 }, { text: " ok ", cells: 0 },
      { text: "日", cells: 2 }, { text: "👍🏽", cells: 2 },
    ])
  })
})
