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
export function trace(history: Overview["history"], key: "cpu" | "memory" | "temperature") {
  let previous: number | null = null
  let path = ""
  for (const point of history) {
    const value = point[key]
    if (value === null) {
      previous = null
      continue
    }
    const x = 300 - point.age
    const y = 100 - Math.min(100, Math.max(0, value))
    path += previous === null || previous - point.age > 8 ? `M${x} ${y}h0` : `L${x} ${y}`
    previous = point.age
  }
  return path
}
