// The mouse as a program asked to hear of it.

import type { Modes } from "./emulator"

export type MouseAction = "press" | "release" | "move"

export interface MouseReport {
  action: MouseAction
  /** 0 left, 1 middle, 2 right; 3 for none, while moving. */
  button: number
  /** From 0. */
  col: number
  row: number
  shift: boolean
  alt: boolean
  ctrl: boolean
}

export function mouseReport(modes: Pick<Modes, "mouse" | "sgrMouse">, event: MouseReport): string | Uint8Array | null {
  const { action, button, col, row } = event
  const { mouse } = modes
  if (mouse === "none" || button > 3) return null
  if (action === "move" && !(mouse === "any" || (mouse === "drag" && button < 3))) return null
  if (action === "release" && mouse === "press") return null
  const keys = mouse === "press" ? 0 : (event.shift ? 4 : 0) + (event.alt ? 8 : 0) + (event.ctrl ? 16 : 0)
  const code = button + keys + (action === "move" ? 32 : 0)
  if (modes.sgrMouse) return `\x1b[<${code};${col + 1};${row + 1}${action === "release" ? "m" : "M"}`
  // One byte for each number, which only reach so far.
  if (col > 222 || row > 222) return null
  const old = action === "release" ? 3 + keys : code
  return new Uint8Array([0x1b, 0x5b, 0x4d, 32 + old, 33 + col, 33 + row])
}
