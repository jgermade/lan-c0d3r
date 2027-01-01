import { afterEach, expect, it, vi } from "vitest"
import { machineStatusNotice, showConnectionToast } from "./toast"

// The toast uses a small DOM surface; use a minimal event-capable node fixture
// rather than add a browser/DOM dependency to the existing unit suite.
class NodeFixture extends EventTarget {
  children: NodeFixture[] = []
  dataset: Record<string, string> = {}
  className = ""
  textContent = ""
  type = ""
  isConnected = true
  parent?: NodeFixture
  constructor(readonly tag: string) { super() }
  querySelector(selector: string) { return this.children.find(node => selector === `[data-key="${node.dataset.key}"]`) }
  classList = { add: (name: string) => { this.className += " " + name } }
  get childElementCount() { return this.children.length }
  setAttribute() {}
  append(...nodes: NodeFixture[]) {
    nodes.forEach(node => { node.parent = this; this.children.push(node) })
  }
  remove() {
    this.isConnected = false
    if (this.parent) this.parent.children = this.parent.children.filter(node => node !== this)
  }
}

afterEach(() => {
  for (const node of Array.from(document.body.children)) node.remove()
  vi.useRealTimers()
  vi.unstubAllGlobals()
})

it("reloads only the current tab on an explicit access recovery action", () => {
  vi.useFakeTimers()
  const body = new NodeFixture("body")
  const reload = vi.fn()
  const open = vi.fn()
  const location = { href: "https://gateway.example/#/security", reload }
  vi.stubGlobal("document", { body, createElement: (tag: string) => new NodeFixture(tag) })
  vi.stubGlobal("window", { location, open })
  const action = () => body.children[0]?.children[0]?.children.find(node => node.className === "lc-toast-action")

  showConnectionToast(false, "network")
  expect(action()).toBeUndefined()
  expect(reload).not.toHaveBeenCalled()

  showConnectionToast(false, "access")
  const reconnect = action()!
  expect(reconnect.tag).toBe("button")
  expect(reconnect.type).toBe("button")
  expect(reconnect.textContent).toBe("Reconnect")
  expect(reload).not.toHaveBeenCalled()
  reconnect.dispatchEvent(new Event("click"))
  expect(reload).toHaveBeenCalledOnce()
  expect(open).not.toHaveBeenCalled()
  expect(location.href).toBe("https://gateway.example/#/security")

  showConnectionToast(true)
  expect(action()).toBeUndefined()
  expect(reload).toHaveBeenCalledOnce()
})

it("reports prolonged stale machine status once and clears it on recovery", () => {
  vi.useFakeTimers()
  const body = new NodeFixture("body")
  vi.stubGlobal("document", { body, createElement: (tag: string) => new NodeFixture(tag) })
  const notice = machineStatusNotice()
  notice(true)
  notice(false)
  vi.advanceTimersByTime(1000)
  expect(body.children).toHaveLength(0)
  notice(true)
  vi.advanceTimersByTime(1000)
  const stack = body.children[0]
  const first = stack.children[0]
  expect(first.dataset.key).toBe("machine-status")
  notice(true)
  expect(stack.children[0]).toBe(first)
  notice(false)
  vi.advanceTimersByTime(300)
  expect(stack.children).toHaveLength(0)
  notice(true)
  vi.advanceTimersByTime(1000)
  expect(stack.children).toHaveLength(1)
  vi.advanceTimersByTime(7000)
  notice(true)
  vi.advanceTimersByTime(1000)
  expect(stack.children).toHaveLength(0)
})
