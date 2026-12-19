import type { Machine, parseHost } from "./api"

type Overview = ReturnType<typeof parseHost>

/** Reuse a registered SSH target with a literal local address, never just a matching display name. */
export function hostTarget(machines: Machine[], host: Overview) {
  const local = new Set(["127.0.0.1", "::1", "localhost", ...host.interfaces.flatMap((link) => link.addresses)])
  const candidates = machines.filter((machine) => local.has(machine.host))
  return candidates.find((machine) => machine.ssh.state === "ready" && machine.ssh.capabilities?.tools.tmux)
    ?? candidates.find((machine) => machine.ssh.state === "ready") ?? candidates[0] ?? null
}

/** Plot the actual elapsed time and leave gaps across missing readings. */
export function trace<K extends string>(history: ({age: number} & Record<K, number | null>)[], key: K, peak = 100) {
  let previous: number | null = null
  let path = ""
  for (const point of history) {
    const value = point[key]
    if (value === null) {
      previous = null
      continue
    }
    const x = 300 - point.age
    const y = 100 - Math.min(100, Math.max(0, value * 100 / peak))
    path += previous === null || previous - point.age > 8 ? `M${x} ${y}h0` : `L${x} ${y}`
    previous = point.age
  }
  return path
}

/** Both directions share the same scale within each interface. */
export function traffic(link: Overview["interfaces"][number]) {
  const latest = link.history.at(-1)
  const peak = link.history.reduce((max, p) => Math.max(max, p.rx ?? 0, p.tx ?? 0), 1)
  return {
    ...link, rx: latest?.rx ?? null, tx: latest?.tx ?? null,
    inbound: trace(link.history, "rx", peak), outbound: trace(link.history, "tx", peak),
  }
}
