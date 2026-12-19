import { expect, it } from "vitest"
import { capacity, shelf } from "./books"

it("keeps the machine and unopened sessions in order without duplicate or foreign tabs", () => {
  const tabs = [
    { key: "2/b", session: "b", machine: 2 },
    { key: "1/a", session: "a", machine: 1 },
    { key: "2/new", session: "new", machine: 2 },
  ]
  const books = shelf(2, [{ name: "a" }, { name: "b" }, { name: "c" }], tabs)
  expect(books.map((book) => book.key)).toEqual(["machines", "2/a", "2/b", "2/c", "2/new"])
  expect(books[2]).toBe(tabs[0])
})

it("reserves spines and gaps and always keeps one book open", () => {
  expect(capacity(375, 12)).toBe(1)
  expect(capacity(1248, 3)).toBe(1)
  expect(capacity(1296, 3)).toBe(2)
  expect(capacity(2000, 4)).toBe(3)
})
