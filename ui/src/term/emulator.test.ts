import { describe, expect, it } from "vitest"
import { Emulator, linePieces, type EmulatorOptions } from "./emulator"

const theme = { foreground: "#ffffff", background: "#102030" }

function open(cols = 10, rows = 4, options: Partial<EmulatorOptions> = {}) {
  const replies: string[] = []
  const emulator = new Emulator({ cols, rows, scrollback: 100, theme, onReply: (data) => replies.push(data), ...options })
  return { emulator, replies, text: () => emulator.lines.map((line) => line.text()) }
}

describe("OSC 133 history headings", () => {
  it("waits for execution and keeps only the first row marked through reflow", () => {
    const { emulator } = open(20, 3)
    emulator.write("\x1b]13")
    emulator.write("3;A;aid=1\x07$ \x1b]133;B\x1b\\echo test")
    expect(emulator.lines[0].submitted).toBe(false)
    emulator.resize(16, 3)
    emulator.write("\r\n\x1b]133;C\x07test\r\n\x1b]133;D;0\x07")
    expect(emulator.lines[0].submitted).toBe(true)
    emulator.resize(6, 3)
    const all = [...emulator.scrollback, ...emulator.lines]
    expect(all.filter(line => line.submitted)).toEqual([all[0]])
    expect(all[0].text()).toBe("$ echo")
  })

  it("ignores cancelled and alternate screen prompts and clears erased headings", () => {
    const { emulator } = open()
    emulator.write("\x1b]133;A\x07$ x\x1b]133;D\x07\x1b]133;C\x07")
    expect(emulator.lines[0].submitted).toBe(false)
    emulator.write("\x1b[?1049h\x1b]133;A\x07foo\x1b]133;C\x07")
    expect(emulator.lines[0].submitted).toBe(false)
    emulator.write("\x1b[?1049l\r\x1b]133;A\x07$ y\x1b]133;C\x07")
    expect(emulator.lines[0].submitted).toBe(true)
    emulator.write("\x1b[2K")
    expect(emulator.lines[0].submitted).toBe(false)
  })
})

describe("characters", () => {
  // What tmux 3.6a answers for the cursor after each.
  it.each([
    ["⚠️", 2], ["👍🏽", 2], ["👩‍💻", 2], ["⏺", 1], ["⏵", 1], ["❤️", 2], ["👍", 2], ["日", 2], ["🇪🇸", 2], ["①", 1], ["…", 1],
    ["─", 1], ["é", 1], ["e\u0301", 1], ["\u200b", 0], ["▐▛███▜▌", 7], ["✻", 1], ["⎿", 1],
  ])("%s takes %d cells, as in tmux", (char, cells) => {
    const { emulator } = open(20)
    emulator.write(char)
    expect(emulator.column).toBe(cells)
    expect(emulator.lines[0].text()).toBe(char === "\u200b" ? "" : char)
  })

  it("puts together a character that came in parts", () => {
    const { emulator, text } = open()
    for (const byte of new TextEncoder().encode("ñ👩‍💻\x1b[31mx")) emulator.write(new Uint8Array([byte]))
    expect(text()[0]).toBe("ñ👩‍💻x")
    expect(linePieces(emulator.lines[0], theme).map(({ text, cells }) => [text, cells])).toEqual([["ñ👩‍💻", 3], ["x", 1]])
  })

  it("does not join what a movement separates", () => {
    const { emulator, text } = open()
    emulator.write("a\x1b[1;3H\u0301b")
    expect(text()[0]).toBe("a b")
  })
})

describe("the screen", () => {
  it("adds lines with the background in use", () => {
    const { emulator } = open()
    emulator.write("a\x1b[44m\x1b[T")
    expect(emulator.lines[0].styles[0].bg).toBe(4)
  })

  it("restores a cursor where it was, whatever scrolled since", () => {
    const { emulator } = open()
    emulator.write("\x1b[2;3H\x1b7\x1b[4;1H\n\n\x1b8")
    expect([emulator.column, emulator.cursor.y]).toEqual([2, 1])
  })

  it("moves inside the region in origin mode", () => {
    const { emulator, replies } = open()
    emulator.write("\x1b[2;3r\x1b[?6h\x1b[2;2H\x1b[4G\x1b[6n\x1b[9;1H")
    expect(replies).toEqual(["\x1b[2;4R"])
    expect(emulator.cursor.y).toBe(2)
  })

  it("has tab stops to set and clear", () => {
    const { emulator } = open(30)
    emulator.write("\x1b[1;4H\x1bH\r\t")
    expect(emulator.column).toBe(3)
    emulator.write("\x1b[g\r\t")
    expect(emulator.column).toBe(8)
    emulator.write("\t\x1b[Z")
    expect(emulator.column).toBe(8)
  })

  it("erases to the last cell, there too", () => {
    const { emulator, text } = open(3, 2)
    emulator.write("abcdef\x1b[1J")
    expect(text()).toEqual(["", ""])
  })

  it("repeats a character", () => {
    const { emulator, text } = open()
    emulator.write("─\x1b[4b")
    expect(text()[0]).toBe("─────")
  })

  it("keeps lines above, and drops the oldest tenth when full", () => {
    const { emulator } = open()
    for (let i = 0; i < 104; i++) emulator.write(`${i}\r\n`)
    expect(emulator.scrollback.length).toBe(91)
    expect(emulator.scrollback[0].text()).toBe("10")
    emulator.write("\x1b[3J")
    expect(emulator.scrollback).toEqual([])
  })

  it("keeps the main screen while a program uses the other", () => {
    const { emulator, text } = open()
    emulator.write("$ vim\x1b[?1049h\x1b[2J\x1b[Hfile")
    expect([emulator.alternate, text()[0]]).toEqual([true, "file"])
    emulator.write("\n\n\n\n\n\n\x1b[?1049l")
    expect([emulator.alternate, text()[0], emulator.column, emulator.scrollback.length]).toEqual([false, "$ vim", 5, 0])
  })
})

describe("a new size", () => {
  it("wraps the text anew, and back, with the cursor in its place", () => {
    const { emulator, text } = open(10, 4)
    emulator.write("0123456789abcde\r\n$ ls")
    emulator.resize(5, 4)
    expect(text()).toEqual(["01234", "56789", "abcde", "$ ls"])
    expect([emulator.column, emulator.cursor.y]).toEqual([4, 3])
    emulator.resize(4, 4)
    expect([...emulator.scrollback.map((line) => line.text()), ...text()]).toEqual(["0123", "4567", "89ab", "cde", "$ ls"])
    emulator.resize(20, 4)
    expect(text()).toEqual(["0123456789abcde", "$ ls", "", ""])
    expect([emulator.column, emulator.cursor.y]).toEqual([4, 1])
  })

  it("does not cut a wide character in two", () => {
    const { emulator, text } = open(6, 3)
    emulator.write("ab日本")
    emulator.resize(3, 3)
    expect(text()).toEqual(["ab", "日", "本"])
  })

  it("hides lines above when it gets lower, and brings them back", () => {
    const { emulator, text } = open(10, 4)
    emulator.write("a\r\nb\r\nc\r\nd")
    emulator.resize(10, 2)
    expect(text()).toEqual(["c", "d"])
    emulator.resize(10, 4)
    expect(text()).toEqual(["a", "b", "c", "d"])
    expect(emulator.cursor.y).toBe(3)
  })

  it("leaves a full-screen program its own screen to draw", () => {
    const { emulator, text } = open(10, 4)
    emulator.write("$ vim\x1b[?1049hone\r\ntwo\r\nthree\r\nfour")
    emulator.resize(4, 2)
    expect(text()).toEqual(["thre", "four"])
    emulator.write("\x1b[?1049l")
    expect(text()).toEqual(["$ vi", "m"])
  })
})

describe("what programs ask", () => {
  it("answers who it is, where the cursor is, its colours and modes", () => {
    const { emulator, replies } = open()
    emulator.write("ab\x1b[c\x1b[>c\x1b[5n\x1b[6n\x1b]11;?\x07\x1b[?2026$p\x1b[?9999$p\x1b[18t")
    expect(replies).toEqual([
      "\x1b[?1;2c", "\x1b[>0;276;0c", "\x1b[0n", "\x1b[1;3R", "\x1b]11;rgb:1010/2020/3030\x1b\\",
      "\x1b[?2026;2$y", "\x1b[?9999;0$y", "\x1b[8;4;10t",
    ])
  })

  it("copies, and never says what the clipboard has", () => {
    const copied: string[] = []
    const { emulator, replies } = open(10, 4, { onCopy: (text) => copied.push(text) })
    emulator.write(`\x1b]52;c;${btoa(String.fromCharCode(...new TextEncoder().encode("ñandú")))}\x07`)
    emulator.write("\x1b]52;c;?\x07\x1b]52;c;%%\x07")
    expect(copied).toEqual(["ñandú"])
    expect(replies).toEqual([])
  })

  it("keeps the modes that change what is typed", () => {
    const { emulator } = open()
    emulator.write("\x1b[?1h\x1b[?2004h\x1b[?1002h\x1b[?1006h\x1b[?25l\x1b[5 q\x1b[?2026h")
    expect(emulator.modes).toMatchObject({
      applicationCursor: true, bracketedPaste: true, mouse: "drag", sgrMouse: true, cursorVisible: false, cursorShape: "bar", cursorBlink: true,
    })
    expect(emulator.synchronized).toBe(true)
    emulator.write("\x1bc")
    expect(emulator.modes).toMatchObject({ mouse: "none", cursorVisible: true })
  })

  it("shows nothing of what it does not know, nor of what never ends", () => {
    const { emulator, text } = open()
    emulator.write("\x1b]0;title\x07\x1bPq#0\x1b\\\x1b[?77h\x1b[1;2;3q\x1b_x\x1b\\ok\x1b]2;" + "x".repeat(3 << 20))
    emulator.write("\x07!")
    expect(text()[0].startsWith("ok")).toBe(true)
  })
})
