export const MAX_DROP_FILE = 32 * 1024 * 1024
export const MAX_DROP_BATCH = 64 * 1024 * 1024
export const MAX_DROP_FILES = 8

/** The server enforces its own size and name limits as well. */
export function dropBatch(files: readonly File[]): File[] {
  if (!files.length) return []
  if (files.length > MAX_DROP_FILES) throw new Error("Drop up to 8 files at once.")
  if (files.some(file => file.size > MAX_DROP_FILE)) throw new Error("Files may be at most 32 MiB each.")
  if (files.reduce((sum, file) => sum + file.size, 0) > MAX_DROP_BATCH) throw new Error("A batch may be at most 64 MiB.")
  return [...files]
}

/** Text only, no Enter; single quotes preserve spaces and shell metacharacters. */
export function pastePath(path: string, windows: boolean): string {
  return windows ? "'" + path.replaceAll("'", "''") + "'" : "'" + path.replaceAll("'", "'\\''") + "'"
}

/** What a drag carries. Files win: an image dragged from a page has text too. */
export function dragKind(data: DataTransfer | null): "files" | "text" | "" {
  const types = Array.from(data?.types ?? [])
  return types.includes("Files") ? "files" : types.includes("text/plain") ? "text" : ""
}

/** The files of a drop. A folder has no bytes of its own to upload. */
export function droppedFiles(data: DataTransfer): File[] {
  if (Array.from(data.items).some(item => item.kind === "file" && item.webkitGetAsEntry?.()?.isDirectory)) {
    throw new Error("Drop individual files, not folders.")
  }
  return Array.from(data.files)
}

/** `0 B`, `1.5 KiB`, `32 MiB`. */
export function fileSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`
  const kib = bytes / 1024
  const [value, unit] = kib < 1024 ? [kib, "KiB"] : [kib / 1024, "MiB"]
  return `${Number(value.toFixed(1))} ${unit}`
}
