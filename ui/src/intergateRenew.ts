import type { Fetch } from "./api"

const RENEW_PATH = "/__intergate/renew"
export const RENEW_TIMEOUT_MS = 8_000
export const RENEW_FAILURE_COOLDOWN_MS = 15_000

/**
 * Intergate's dashboard occupies the parent DNS host, never an arbitrary
 * domain from a response. Only it can receive a credentialed CORS request.
 */
export function intergateRenewURL(raw: string, origin: string): string | null {
  try {
    const current = new URL(origin)
    const dashboard = new URL(raw)
    const labels = current.hostname.split(".")
    if (current.protocol !== "https:" || labels.length < 3 || labels.some(label => !label) ||
        dashboard.protocol !== "https:" || dashboard.hostname !== labels.slice(1).join(".") ||
        dashboard.port !== current.port || dashboard.username || dashboard.password ||
        dashboard.pathname !== RENEW_PATH || dashboard.search || dashboard.hash) return null
    return dashboard.href
  } catch {
    return null
  }
}

/**
 * Ask the dashboard to validate its existing authenticated session (including
 * browser-managed DBSC renewal), then exchange its short, single-use grant
 * on our own origin. Keep the token only in memory; no redirects or URL tokens.
 */
export async function renewIntergateAccess(fetcher: Fetch, raw: string, origin: string): Promise<boolean> {
  const dashboard = intergateRenewURL(raw, origin)
  if (!dashboard) return false
  const controller = new AbortController()
  let timer: ReturnType<typeof setTimeout> | undefined
  const handshake = async () => {
    const common: RequestInit = {
      method: "POST",
      headers: { "content-type": "application/json", accept: "application/json" },
      redirect: "error", cache: "no-store", signal: controller.signal,
    }
    const grant = await fetcher(dashboard, { ...common, mode:"cors", credentials:"include", body:"{}" })
    if (!grant.ok) return false
    const payload: unknown = await grant.json()
    if (controller.signal.aborted || typeof payload !== "object" || payload === null ||
        !("token" in payload) || typeof payload.token !== "string" ||
        payload.token.length === 0 || payload.token.length > 4096) return false
    const received = await fetcher(RENEW_PATH, {
      ...common, mode:"same-origin", credentials:"same-origin",
      body: JSON.stringify({ token: payload.token }),
    })
    return received.status === 204
  }
  try {
    return await Promise.race([
      handshake(),
      new Promise<false>(resolve => {
        timer = setTimeout(() => {
          resolve(false)
          controller.abort()
        }, RENEW_TIMEOUT_MS)
      }),
    ])
  } catch {
    // A user may need a top-level sign-in; keep the original tab intact.
    return false
  } finally {
    if (timer !== undefined) clearTimeout(timer)
  }
}
