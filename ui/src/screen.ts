// xterm.js on the page, wired to a `TerminalConnection`. xterm.js and its
// CSS are loaded here, when the first terminal opens, so the machines page
// does not carry them. (Imports written in a component's script are bundled
// with it: this one has to live in a module.)

import { binaryStringBytes, TerminalConnection, type TerminalState } from "./terminal"

export interface Screen {
  retry(): void
  focus(): void
  /** Closes the connection and removes the terminal. */
  dispose(): void
}

export async function openScreen(
  host: HTMLElement,
  url: (cols: number, rows: number) => string,
  onState: (state: TerminalState) => void,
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
  term.open(host)
  // A hidden terminal (its tab is not in front) has no size to fit to.
  const fitShown = () => {
    if (host.clientWidth > 0 && host.clientHeight > 0) fit.fit()
  }
  fitShown()

  const connection = new TerminalConnection({
    url,
    onOutput: (data) => term.write(data),
    onState: (state) => {
      onState(state)
      if (state.kind === "open") term.focus()
    },
  })
  term.onData((data) => connection.send(data))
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

  connection.connect(term.cols, term.rows)
  return {
    retry: () => connection.retry(),
    focus: () => term.focus(),
    dispose: () => {
      clearTimeout(settle)
      observer.disconnect()
      connection.close()
      term.dispose()
    },
  }
}
