// Client for the lan-coders HTTP API.

export interface Health {
  status: string
  version: string
}

type Fetch = (input: string, init?: RequestInit) => Promise<Response>

const browserFetch: Fetch = (input, init) => fetch(input, init)

/** Reads `GET /api/health`. */
export async function fetchHealth(fetchFn: Fetch = browserFetch): Promise<Health> {
  const response = await fetchFn("/api/health", { headers: { accept: "application/json" } })
  if (!response.ok) {
    throw new Error(`health check failed: HTTP ${response.status}`)
  }
  return parseHealth(await response.json())
}

/** Checks the shape of a health response instead of trusting it. */
export function parseHealth(value: unknown): Health {
  if (typeof value !== "object" || value === null) {
    throw new Error("health check failed: not a JSON object")
  }
  const { status, version } = value as Record<string, unknown>
  if (typeof status !== "string" || typeof version !== "string") {
    throw new Error("health check failed: missing status or version")
  }
  return { status, version }
}
