import { expect, it } from "vitest"
import { folderRows } from "./editor"

it("expands nested folders, collapses only their descendants and keeps duplicate names distinct", () => {
  const dir = (name: string) => ({ name, directory: true })
  const file = { name: "index.ts", directory: false }
  const root = folderRows([], "", [dir("src"), dir("src2"), file])
  const src = folderRows(root, "src", [dir("ui"), file])
  const nested = folderRows(src, "src/ui", [file])
  expect(nested[2]).toMatchObject({ depth: 2, path: "src/ui/index.ts" })
  const both = folderRows(nested, "src2", [file])
  expect(folderRows(both, "src")).toEqual(folderRows(root, "src2", [file]))
  expect(folderRows(root, "src", [])[0].expanded).toBe(true)
  expect(folderRows(both, "", [file])).toHaveLength(1)
})
