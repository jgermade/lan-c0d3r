// The terminal and machine views must not download Monaco until a file opens.
export async function openEditor(...args: Parameters<typeof import("./monaco").mount>) {
  const { mount } = await import("./monaco")
  return mount(...args)
}

type Entry = { name: string; directory: boolean }
export type Row = Entry & { path: string; depth: number; expanded: boolean }

export function folderRows(rows: Row[], path: string, children?: Entry[]): Row[] {
  const parent = rows.find(row => row.path === path && row.directory)
  if (path && !parent) return rows
  const depth = parent ? parent.depth + 1 : 0
  const added = (children ?? []).map(entry => ({
    ...entry, path: path ? path + "/" + entry.name : entry.name, depth, expanded: false,
  }))
  if (!parent) return added
  const index = rows.indexOf(parent)
  let end = index + 1
  while (end < rows.length && rows[end].depth > parent.depth) end++
  return [...rows.slice(0, index), { ...parent, expanded: children !== undefined }, ...added, ...rows.slice(end)]
}
