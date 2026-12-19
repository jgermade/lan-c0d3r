import { expect, it } from "vitest"
import { capacity, leftOfPanels, shelf, shelfTabs } from "./books"

it("mirrors the spine order beside open tabs without duplicating the machine button", () => {
  const books = shelf(1, ["a", "b", "c", "d"].map(name => ({ name })), [])
  const visible = new Set(["1/d", "1/a"])
  expect(shelfTabs(books, visible, false).map(t => t.session)).toEqual(["a", "b", "c", "d"])
  expect(shelfTabs(books, visible, true).map(t => t.session)).toEqual(["b", "a", "d", "c"])
})

it("keeps the open panels together and the outer spines in order", () => {
  const books = shelf(1, ["a", "b", "c", "d", "e"].map(name => ({ name })), [])
  for (const visible of [new Set(["1/a", "1/d"]), new Set(["1/d", "1/a"])]) {
    const closed = books.filter(book => !visible.has(book.key))
    expect(closed.map(book => leftOfPanels(books, visible, book.key))).toEqual([true, true, false, false])
  }
})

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

it("puts the host overview on the gateway shelf without duplicating its logo in the tabs", () => {
  const local = shelf(2, [{ name: "sh-host" }], [], { gateway: true })
  expect(local.map(book => book.key)).toEqual(["host", "machines", "2/sh-host"])
  expect(shelfTabs(local, new Set(["host"]), false).map(tab => tab.key)).toEqual(["2/sh-host"])
  expect(shelf(1, [], []).map(book => book.key)).toEqual(["machines"])
})

it("hides a closed session and its miniature without hiding a replacement or another machine", () => {
  const sessions = [{ name: "main", created_at: 20 }]
  const options = { dismissed: { "1/main": 20 } }
  const books = shelf(1, sessions, [], options)
  expect(books.map(book => book.key)).toEqual(["machines"])
  expect(shelfTabs(books, new Set(["machines"]), false)).toEqual([])
  expect(sessions).toHaveLength(1)
  expect(shelf(2, sessions, [], options)).toHaveLength(2)
  expect(shelf(1, [{ name: "main", created_at: 21 }], [], options)).toHaveLength(2)
})
