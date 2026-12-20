import type { Machine, parseHost } from "./api"

type Overview = ReturnType<typeof parseHost>

/** SSH runs on the gateway. Never infer its identity from a LAN address or a DNS name. */
export function hostTarget(machines: Machine[]) {
  const candidates = machines.filter(machine => machine.host === "127.0.0.1" || machine.host === "::1")
  return candidates.find(machine => machine.ssh.state === "ready") ?? candidates[0] ?? null
}

export function hostName(hostname: string | null, machines: Pick<Machine, "name">[]) {
  const base = (hostname ?? "").split(".")[0].toLowerCase().replace(/[^a-z0-9-]+/g, "-")
    .slice(0, 32).replace(/^-+|-+$/g, "") || "host"
  const used = new Set(machines.map(machine => machine.name))
  if (!used.has(base)) return base
  for (let n = 2; ; n++) {
    const suffix = "-" + n
    const name = base.slice(0, 32 - suffix.length) + suffix
    if (!used.has(name)) return name
  }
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

/** Samples arrive every five seconds. Never snap across a missing interval. */
export function nearestSample<T extends { age: number }>(history: T[], age: number): T | null {
  let nearest: T | null = null
  let distance = 4
  for (const point of history) {
    const delta = Math.abs(point.age - age)
    if (delta <= distance) {
      nearest = point
      distance = delta
    }
  }
  return nearest
}
