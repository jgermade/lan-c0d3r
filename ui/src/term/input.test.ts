import { describe, expect, it } from "vitest"
import { Mirror, PAD } from "./input"

/** What a program's line holds after each change of the field. */
function line() {
  const mirror = new Mirror()
  let typed = [..."> "]
  return {
    mirror,
    field(value: string, erasing = false) {
      const { erased, text } = mirror.change(PAD + value, erasing)
      typed = typed.slice(0, typed.length - erased).concat([...text])
      return typed.join("")
    },
  }
}

describe("what a phone's keyboard does to the text", () => {
  it("types letter by letter", () => {
    const { field } = line()
    expect(["h", "ho", "hol", "hola", "hola "].map((value) => field(value)).at(-1)).toBe("> hola ")
  })

  it("corrects a finished word, once", () => {
    const { field } = line()
    field("helo")
    expect(field("hello")).toBe("> hello")
    expect(field("hello ")).toBe("> hello ")
  })

  it("corrects a word with another after it", () => {
    const { field } = line()
    field("teh cat")
    expect(field("the cat")).toBe("> the cat")
  })

  it("completes a word", () => {
    const { field } = line()
    field("autoc")
    expect(field("autocompletar ")).toBe("> autocompletar ")
  })

  it("erases, also what it did not type", () => {
    const { field, mirror } = line()
    field("ab")
    expect(field("a", true)).toBe("> a")
    expect(field("", true)).toBe("> ")
    expect(mirror.change(PAD.slice(1), true)).toEqual({ erased: 1, text: "" })
    expect(mirror.spent).toBe(true)
  })

  it("erases an emoji or an accent as one", () => {
    const mirror = new Mirror()
    mirror.change(`${PAD}a👩‍💻`, false)
    expect(mirror.change(`${PAD}a`, true)).toEqual({ erased: 1, text: "" })
    // The two halves of a character are not taken apart.
    mirror.change(`${PAD}👍`, false)
    expect(mirror.change(`${PAD}👎`, false)).toEqual({ erased: 1, text: "👎" })
  })

  it("does not erase what a key changed since", () => {
    const { mirror } = line()
    mirror.change(`${PAD}hel`, false)
    // Tab: the shell completed it.
    mirror.settle()
    expect(mirror.change(`${PAD}hello`, false)).toEqual({ erased: 0, text: "lo" })
    expect(mirror.change(`${PAD}hell`, true)).toEqual({ erased: 1, text: "" })
  })
})
