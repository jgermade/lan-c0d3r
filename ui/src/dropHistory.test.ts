import { expect, it } from "vitest"
import { dragKind, droppedFiles, fileSize } from "./dropFiles"
import { clearDrops, loadDrops, MAX_PER_SESSION, MAX_RECORDS, recordDrop, type DropRecord } from "./dropHistory"

function memory(initial: string | null = null) {
  let value = initial
  return { getItem: () => value, setItem: (_key: string, next: string) => { value = next } }
}
const record = (n: number, machine = 1, session = "work"): DropRecord =>
  ({ machine, session, name: `f${n}`, path: `/tmp/lan-c0d3r-drop-${machine}-${session}-${n}/f${n}`, size: n, at: n })

it("keeps each session's uploads, newest first, and clears only one session", () => {
  const storage = memory()
  recordDrop(storage, record(1))
  recordDrop(storage, record(2))
  recordDrop(storage, record(3, 2))
  recordDrop(storage, record(4, 1, "other"))
  expect(loadDrops(storage, 1, "work")).toEqual([record(2), record(1)])
  clearDrops(storage, 1, "work")
  expect(loadDrops(storage, 1, "work")).toEqual([])
  expect(loadDrops(storage, 2, "work")).toEqual([record(3, 2)])
  expect(loadDrops(storage, 1, "other")).toEqual([record(4, 1, "other")])
})

it("forgets the oldest uploads past the limits", () => {
  const storage = memory()
  recordDrop(storage, record(0, 99))
  for (let n = 1; n <= MAX_PER_SESSION + 1; n++) recordDrop(storage, record(n))
  const kept = loadDrops(storage, 1, "work")
  expect(kept).toHaveLength(MAX_PER_SESSION)
  expect(kept.at(-1)).toEqual(record(2))
  expect(loadDrops(storage, 99, "work")).toHaveLength(1)
  for (let n = 0; n < MAX_RECORDS; n++) recordDrop(storage, record(n, 100 + n))
  expect(loadDrops(storage, 99, "work")).toEqual([])
})

it("ignores stored values that are not safe to show or paste", () => {
  const good = record(1)
  const bad = [null, 3, { ...good, machine: 0 }, { ...good, session: "a b" }, { ...good, path: "relative" },
    { ...good, path: "/tmp/a\nrm" }, { ...good, size: -1 }, { ...good, at: "now" }]
  expect(loadDrops(memory(JSON.stringify([...bad, good])), 1, "work")).toEqual([good])
  expect(loadDrops(memory("{"), 1, "work")).toEqual([])
  expect(loadDrops(memory("{}"), 1, "work")).toEqual([])
  expect(loadDrops(null, 1, "work")).toEqual([])
  const full = { getItem: () => null, setItem: () => { throw new Error("quota") } }
  expect(() => recordDrop(full, good)).not.toThrow()
})

it("refuses folders and shows sizes", () => {
  const file = new File(["a"], "a")
  const data = (isDirectory: boolean) =>
    ({ items: [{ kind: "file", webkitGetAsEntry: () => ({ isDirectory }) }], files: [file] }) as unknown as DataTransfer
  expect(droppedFiles(data(false))).toEqual([file])
  expect(() => droppedFiles(data(true))).toThrow("folders")
  expect([0, 1536, 32 * 1024 * 1024].map(fileSize)).toEqual(["0 B", "1.5 KiB", "32 MiB"])
})

it("tells dragged files from dragged text", () => {
  const kind = (...types: string[]) => dragKind({ types } as unknown as DataTransfer)
  expect(kind("Files")).toBe("files")
  expect(kind("text/uri-list", "text/plain", "Files")).toBe("files")
  expect(kind("text/plain", "text/html")).toBe("text")
  expect(kind("application/x-other")).toBe("")
  expect(dragKind(null)).toBe("")
})
