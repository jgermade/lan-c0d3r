// xterm.js on the page, wired to a `TerminalConnection`. xterm.js and its
// CSS are loaded here, when the first terminal opens, so the machines page
// does not carry them. (Imports written in a component's script are bundled
// with it: this one has to live in a module.)

import type { MachineStatus } from "./api"
import { assertPasskey } from "./passkeys"
import { copyText } from "./clipboard"
import { binaryStringBytes, TerminalConnection, type TerminalState } from "./terminal"
import { showToast } from "./toast"
import { touchKeyBytes, withCtrl, type TouchKey } from "./touchKeys"

export function terminalColumns(fitted: number, mobile: boolean): number {
  return mobile ? Math.max(80, fitted) : fitted
}

export interface Screen {
  machineStatus(status: MachineStatus): void
  retry(): void
  focus(): void
  /** Paste literal text, without a newline or automatically submitting it. */
  paste(text: string): void
  /** Sends a key of the bar above a phone's keyboard. */
  press(key: TouchKey): void
  /** Holds Ctrl for the next key; `onCtrl` says when it is let go. */
  holdCtrl(on: boolean): void
  /** Closes the connection and removes the terminal. */
  dispose(): void
}

export async function openScreen(
  host: HTMLElement,
  url: (cols: number, rows: number) => string,
  onState: (state: TerminalState) => void,
  reconnect = true,
  onCtrl: (held: boolean) => void = () => undefined,
): Promise<Screen> {
  const [{ Terminal }, { FitAddon }] = await Promise.all([
    import("@xterm/xterm"),
    import("@xterm/addon-fit"),
    import("@xterm/xterm/css/xterm.css"),
  ])
  const term = new Terminal({
    cursorBlink: true,
    fontFamily: 'ui-monospace, SFMono-Regular, Menlo, Consolas, "Liberation Mono", monospace',
    fontSize: 14,
    scrollback: 5000,
    theme: { background: "#0d121c", foreground: "#f1f5f9", cursor: "#a3e635" },
  })
  const fit = new FitAddon()
  term.loadAddon(fit)
  // Write-only OSC 52 handler so tmux copy-mode (mouse drag-release) copies to
  // the browser/OS clipboard. Clipboard read queries (`?`) are ignored.
  term.parser.registerOscHandler(52, (data) => {
    const sep = data.indexOf(";")
    if (sep === -1) return false
    const payload = data.slice(sep + 1)
    if (!payload || payload === "?" || payload.length > 1024 * 1024) return true
    try {
      const binary = atob(payload)
      const bytes = Uint8Array.from(binary, (ch) => ch.charCodeAt(0))
      const text = new TextDecoder().decode(bytes)
      void copyText(text).then((ok) => {
        if (ok) showToast("Copied to clipboard.")
      })
    } catch {
      // Ignore malformed base64.
    }
    return true
  })
  term.open(host)
  const mobile = window.matchMedia("(max-width: 52rem)")
  // A hidden terminal (its tab is not in front) has no size to fit to.
  const fitShown = () => {
    if (!host.clientWidth || !host.clientHeight) return
    const size = fit.proposeDimensions()
    if (!size) return
    // Let the rendered grid overflow its scroll host without widening the pane.
    term.element!.style.minWidth = mobile.matches ? "max-content" : ""
    term.resize(terminalColumns(size.cols, mobile.matches), size.rows)
  }
  fitShown()

  const connection = new TerminalConnection({
    url, reconnect, verify: reconnect ? undefined : assertPasskey,
    onOutput: (data) => term.write(data),
    onState: (state) => {
      onState(state)
      if (state.kind === "open") term.focus()
    },
  })
  let ctrlHeld = false
  const holdCtrl = (on: boolean) => {
    if (on === ctrlHeld) return
    ctrlHeld = on
    onCtrl(on)
  }
  term.onData((data) => {
    // xterm.js also answers the program's queries here, all starting with ESC:
    // those are not the key Ctrl waits for.
    if (!ctrlHeld || data.startsWith("\x1b")) return connection.send(data)
    holdCtrl(false)
    connection.send(withCtrl(data))
  })
  term.onBinary((data) => connection.send(binaryStringBytes(data)))
  term.onResize(({ cols, rows }) => connection.resize(cols, rows))

  // Fits the terminal to its box when the box changes, once it settles; and
  // when its tab comes back to the front.
  let settle: ReturnType<typeof setTimeout> | undefined
  const observer = new ResizeObserver(() => {
    clearTimeout(settle)
    settle = setTimeout(fitShown, 80)
  })
  observer.observe(host)
  mobile.addEventListener("change", fitShown)

  connection.connect(term.cols, term.rows)
  return {
    machineStatus: (status) => connection.machineStatus(status),
    retry: () => connection.retry(),
    focus: () => term.focus(),
    press: (key) => {
      connection.send(touchKeyBytes(key, term.modes.applicationCursorKeysMode, ctrlHeld))
      holdCtrl(false)
      term.scrollToBottom()
    },
    holdCtrl,
    paste: (text) => { term.paste(text); term.focus() },
    dispose: () => {
      clearTimeout(settle)
      observer.disconnect()
      mobile.removeEventListener("change", fitShown)
      connection.close()
      term.dispose()
    },
  }
}
