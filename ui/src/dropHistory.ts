// The files this browser uploaded to each session, newest first. Only names,
// sizes and remote paths are kept (localStorage), never contents; the target's
// own temp cleanup may have removed a listed file.

import { parseStagedFile, SESSION_NAME } from "./api"
import type { StorageLike } from "./tabs"

export interface DropRecord {
  machine: number
  session: string
  name: string
  path: string
  size: number
  /** Unix seconds, by this browser's clock. */
  at: number
}

const STORAGE_KEY = "lan-c0d3r.drops"
export const MAX_PER_SESSION = 20
export const MAX_RECORDS = 200

/** The page's localStorage; `null` where the browser refuses it. */
export function dropStorage(): StorageLike | null {
  try {
    return window.localStorage
  } catch {
    return null
  }
}

/** Anything odd is dropped: a path from here can be pasted into a terminal. */
function parseRecord(value: unknown): DropRecord | null {
  if (typeof value !== "object" || value === null) return null
  const { machine, session, name, path, size, at } = value as Record<string, unknown>
  if (typeof machine !== "number" || !Number.isSafeInteger(machine) || machine < 1) return null
  if (typeof session !== "string" || !SESSION_NAME.test(session)) return null
  if (typeof name !== "string" || typeof at !== "number" || !Number.isFinite(at)) return null
  try {
    return { machine, session, name, at, ...parseStagedFile({ path, size }) }
  } catch {
    return null
  }
}

function loadAll(storage: StorageLike | null): DropRecord[] {
  try {
    const value: unknown = JSON.parse(storage?.getItem(STORAGE_KEY) ?? "[]")
    if (!Array.isArray(value)) return []
    return value.map(parseRecord).filter((record) => record !== null)
  } catch {
    return []
  }
}

function saveAll(storage: StorageLike | null, records: DropRecord[]): void {
  try {
    storage?.setItem(STORAGE_KEY, JSON.stringify(records))
  } catch {
    // Storage full or refused: the history just won't survive a reload.
  }
}

export function loadDrops(storage: StorageLike | null, machine: number, session: string): DropRecord[] {
  return loadAll(storage).filter((record) => record.machine === machine && record.session === session)
}

/** Adds an upload, forgetting the oldest ones past the limits. */
export function recordDrop(storage: StorageLike | null, record: DropRecord): void {
  let inSession = 0
  const kept = [record, ...loadAll(storage)].filter((other) =>
    other.machine !== record.machine || other.session !== record.session || ++inSession <= MAX_PER_SESSION)
  saveAll(storage, kept.slice(0, MAX_RECORDS))
}

/** Forgets one session's history. The remote files are left alone. */
export function clearDrops(storage: StorageLike | null, machine: number, session: string): void {
  saveAll(storage, loadAll(storage).filter((record) => record.machine !== machine || record.session !== session))
}
