import type RFB from "@novnc/novnc"

type Sender = Pick<RFB, "sendKey">
type Key = { label: string; sym: number; code: string }

const key = (label: string, sym: number, code = label): Key => ({ label, sym, code })
const ctrl = key("Ctrl", 0xffe3, "ControlLeft")
const alt = key("Alt", 0xffe9, "AltLeft")
const shift = key("Shift", 0xffe1, "ShiftLeft")
const meta = key("Super", 0xffeb, "MetaLeft")
const tab = key("Tab", 0xff09)
const del = key("Del", 0xffff, "Delete")
const esc = key("Esc", 0xff1b, "Escape")

export const specialKeys = [
  esc, tab, key("Enter", 0xff0d), key("⌫", 0xff08, "Backspace"), key("Ins", 0xff63, "Insert"), del,
  key("Home", 0xff50), key("End", 0xff57), key("PgUp", 0xff55, "PageUp"), key("PgDn", 0xff56, "PageDown"),
  key("←", 0xff51, "ArrowLeft"), key("→", 0xff53, "ArrowRight"),
  key("↑", 0xff52, "ArrowUp"), key("↓", 0xff54, "ArrowDown"),
  key("Space", 0x20), key("Menu", 0xff67, "ContextMenu"),
  key("Print", 0xff61, "PrintScreen"), key("Pause", 0xff13),
  ...Array.from({ length: 12 }, (_, i) => key("F" + (i + 1), 0xffbe + i)),
]

export function shortcuts(mac: boolean) {
  const command = mac ? { ...meta, label: "⌘" } : meta
  const switcher = mac ? command : alt
  return [
    [command], [switcher, tab], [switcher, shift, tab],
    [command, key("Space", 0x20)],
    [ctrl, alt, del], [ctrl, shift, esc],
    ...(mac ? [[command, alt, esc]] : [[alt, key("F4", 0xffc1)]]),
  ].map(keys => ({ label: keys.map(k => k.label).join("+"), keys }))
}

export function sendChord(client: Sender, keys: Key[]) {
  const pressed: Key[] = []
  try {
    for (const k of keys) {
      client.sendKey(k.sym, k.code, true)
      pressed.push(k)
    }
  } finally {
    for (const k of pressed.reverse()) client.sendKey(k.sym, k.code, false)
  }
}

/** Send committed text as keysyms without changing the remote clipboard. */
export function typeText(client: Sender, text: string) {
  for (const char of text) {
    const cp = char.codePointAt(0)!
    if (cp < 32 || (cp >= 127 && cp < 160)) continue
    client.sendKey(cp <= 255 || cp === 0x20ac ? cp : 0x01000000 + cp, "")
  }
}

/** noVNC releases held keys on window blur. Also release them on canvas blur
 * when switching panes or opening local controls within the same window. */
export function bindKeyboard(viewport: HTMLElement, openMenu: () => void) {
  const held = new Set<string>()
  const listeners = new AbortController()
  const options = { capture: true, signal: listeners.signal }
  viewport.addEventListener("keydown", event => {
    if (!(event.target instanceof HTMLCanvasElement)) return
    if (event.code === "F8" && !event.ctrlKey && !event.altKey && !event.metaKey && !event.shiftKey) {
      event.preventDefault()
      event.stopPropagation()
      if (!event.repeat) openMenu()
      return
    }
    if (event.code) held.add(event.code)
  }, options)
  viewport.addEventListener("keyup", event => held.delete(event.code), options)
  viewport.addEventListener("blur", event => {
    if (!(event.target instanceof HTMLCanvasElement)) return
    for (const code of [...held].reverse()) {
      event.target.dispatchEvent(new KeyboardEvent("keyup", { code, bubbles: true }))
    }
    held.clear()
  }, options)
  window.addEventListener("blur", () => held.clear(), { signal: listeners.signal })
  return () => listeners.abort()
}
