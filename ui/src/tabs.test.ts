import { describe, expect, it } from "vitest"
import { directHref, parseRoute, terminalHref } from "./routes"
import { close, DEVICES, follow, groupTabs, isPage, loadTabs, MACHINES, PROFILES, saveTabs, tabKey, tabTitle, toneOf, type StorageLike, type Tab } from "./tabs"

const tab = (machine: number, session: string): Tab => ({ key: tabKey(machine, session), machine, session })

class MemoryStorage implements StorageLike {
  items = new Map<string, string>()
  getItem(key: string): string | null {
    return this.items.get(key) ?? null
  }
  setItem(key: string, value: string): void {
    this.items.set(key, value)
  }
}

describe("tabs", () => {
  it("open a terminal's address as a tab, once", () => {
    const one = follow([], parseRoute(terminalHref(1, "main")))
    expect(one).toEqual({ tabs: [tab(1, "main")], active: "1/main" })

    const two = follow(one.tabs, parseRoute(terminalHref(2, "main")))
    expect(two).toEqual({ tabs: [tab(1, "main"), tab(2, "main")], active: "2/main" })

    const again = follow(two.tabs, parseRoute(terminalHref(1, "main")))
    expect(again.tabs).toBe(two.tabs)
    expect(again.active).toBe("1/main")
  })

  it("preserves open tabs on startup and logo navigation", () => {
    const tabs = [tab(1, "main")]
    for (const hash of ["", "#/"]) {
      const next = follow(tabs, parseRoute(hash))
      expect(next).toEqual({ tabs, active: "host" })
      expect(isPage(next.active)).toBe(true)
    }
  })

  it("group by machine, in the machines' order", () => {
    const shell: Tab = { key: "direct:9", kind: "direct", machine: 9, session: "Shell" }
    const tabs = [tab(2, "b"), shell, tab(1, "main"), tab(2, "a")]
    expect(groupTabs(tabs, [1, 2, 3])).toEqual([
      { machine: 1, tabs: [tab(1, "main")] },
      { machine: 2, tabs: [tab(2, "b"), tab(2, "a")] },
      { machine: 3, tabs: [] },
      { machine: 9, tabs: [shell] },
    ])
    expect(groupTabs([], [1, 2])).toEqual([{ machine: 1, tabs: [] }, { machine: 2, tabs: [] }])
  })

  it("keep the tabs on the machines page", () => {
    const tabs = [tab(1, "main")]
    for (const hash of ["#/machines", "#/m/1", "#/nonsense"]) {
      const next = follow(tabs, parseRoute(hash))
      expect(next.tabs, hash).toBe(tabs)
      expect(next.active, hash).toBe(MACHINES)
    }
  })

  it("keep the tabs on the profiles page", () => {
    const tabs = [tab(1, "main")]
    const next = follow(tabs, parseRoute("#/profiles"))
    expect(next).toEqual({ tabs, active: PROFILES })
    expect(isPage(PROFILES) && isPage(MACHINES)).toBe(true)
    expect(isPage("1/main")).toBe(false)
  })

  it("keep the tabs on the devices page", () => {
    const tabs = [tab(1, "main")]
    expect(follow(tabs, parseRoute("#/devices"))).toEqual({ tabs, active: DEVICES })
    expect(isPage(DEVICES)).toBe(true)
  })

  it("bring the same machine's next tab forward when the one in front closes", () => {
    const tabs = [tab(1, "a"), tab(2, "x"), tab(1, "b"), tab(1, "c")]
    expect(close(tabs, "1/b", "1/b").active).toBe("1/c")
    expect(close(tabs, "1/a", "1/a").active).toBe("1/b")
    expect(close(tabs, "1/c", "1/c").active).toBe("1/b")
  })

  it("show the machine's details after its last tab, not another machine", () => {
    const tabs = [tab(1, "a"), tab(2, "c"), tab(3, "d")]
    expect(close(tabs, "2/c", "2/c")).toEqual({ tabs: [tab(1, "a"), tab(3, "d")], active: MACHINES })
    expect(close([tab(1, "a")], "1/a", "1/a")).toEqual({ tabs: [], active: MACHINES })
  })

  it("keeps a visible neighbor when it has one", () => {
    const tabs = [tab(1, "a"), tab(1, "b"), tab(2, "c")]
    expect(close(tabs, "1/b", "1/b", ["1/a"]).active).toBe("1/a")
    expect(close(tabs, "1/b", "1/b", [MACHINES]).active).toBe(MACHINES)
    expect(close(tabs, "1/b", "1/b", ["host"]).active).toBe("host")
  })

  it("leave the front alone when another tab closes", () => {
    const tabs = [tab(1, "a"), tab(1, "b")]
    expect(close(tabs, "1/a", "1/b")).toEqual({ tabs: [tab(1, "b")], active: "1/b" })
    expect(close(tabs, "1/a", MACHINES)).toEqual({ tabs: [tab(1, "b")], active: MACHINES })
    expect(close(tabs, "9/x", "1/b")).toEqual({ tabs, active: "1/b" })
  })

  it("show the connection as a dot", () => {
    expect(toneOf({ kind: "open" })).toBe("open")
    expect(toneOf({ kind: "connecting", attempt: 1 })).toBe("busy")
    expect(toneOf({ kind: "waiting", attempt: 2, seconds: 2, reason: "down" })).toBe("busy")
    expect(toneOf({ kind: "detached" })).toBe("idle")
    expect(toneOf(undefined)).toBe("idle")
    expect(toneOf({ kind: "ended" })).toBe("bad")
    expect(toneOf({ kind: "failed", message: "no", code: null })).toBe("bad")
  })

  it("say where a tab is and how it is", () => {
    expect(tabTitle(tab(1, "work"), "mac-mini", "open")).toBe("work on mac-mini · attached")
    expect(tabTitle(tab(1, "work"), "", "idle")).toBe("work · not attached")
  })

  it("come back after a reload", () => {
    const storage = new MemoryStorage()
    expect(loadTabs(storage)).toEqual([])
    saveTabs(storage, [tab(1, "a"), tab(3, "b")])
    expect(loadTabs(storage)).toEqual([tab(1, "a"), tab(3, "b")])
  })

  it("drop anything odd that was stored", () => {
    const storage = new MemoryStorage()
    for (const stored of ["not json", "{}", '"text"', "null"]) {
      storage.items.set("lan-c0d3r.tabs", stored)
      expect(loadTabs(storage), stored).toEqual([])
    }
    storage.items.set(
      "lan-c0d3r.tabs",
      JSON.stringify([
        { machine: 1, session: "ok" },
        { machine: 1, session: "ok" },
        { machine: 0, session: "zero" },
        { machine: 1.5, session: "half" },
        { machine: "2", session: "text" },
        { machine: 2, session: "a b" },
        { machine: 2, session: "-dash" },
        null,
        7,
        { machine: 2, session: "fine", extra: true },
      ]),
    )
    expect(loadTabs(storage)).toEqual([tab(1, "ok"), tab(2, "fine")])
  })

  it("carry on without storage", () => {
    expect(loadTabs(null)).toEqual([])
    saveTabs(null, [tab(1, "a")])
    const refusing: StorageLike = {
      getItem: () => {
        throw new Error("denied")
      },
      setItem: () => {
        throw new Error("full")
      },
    }
    expect(loadTabs(refusing)).toEqual([])
    expect(() => saveTabs(refusing, [tab(1, "a")])).not.toThrow()
  })
})

it("keeps a temporary host shell separate from tmux tabs of the same name", () => {
  const storage = new MemoryStorage()
  const original = [tab(1, "Shell")]
  const direct = follow(original, parseRoute(directHref(1)))
  expect(direct.tabs[1].kind).toBe("direct")
  expect(follow(direct.tabs, parseRoute(directHref(1))).tabs).toHaveLength(2)
  saveTabs(storage, direct.tabs)
  expect(loadTabs(storage)).toEqual(original)
})

it("opens a local gateway shell without a registered machine", () => {
  const route = parseRoute(directHref(-1))
  expect(route).toEqual({ page: "direct", machine: -1 })
  const opened = follow([], route)
  expect(opened.active).toBe("direct:-1")
  expect(opened.tabs).toEqual([{ key: "direct:-1", kind: "direct", machine: -1, session: "Shell" }])
})
