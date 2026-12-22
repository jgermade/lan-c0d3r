import "./theme.css"
import Gate from "./Gate.html"
import { createApi } from "./api"
import { continueIntegration } from "./integrations"
import { showToast, showConnectionToast } from "./toast"

try {
  const saved = window.localStorage.getItem("lan-c0d3r.theme")
  if (saved === "light" || saved === "dark") {
    document.documentElement.setAttribute("data-theme", saved)
  }
} catch {
  // Storage unavailable.
}

const api = createApi()
let retry: ReturnType<typeof setTimeout> | null = null
const reconnect = async () => {
  retry = null
  if (!api.connectionLost()) return
  try { await api.health() } catch { /* Continue probing, never replay a write. */ }
  if (api.connectionLost() && retry === null) retry = setTimeout(reconnect, 3000)
}
api.onConnectionChange(connected => {
  showConnectionToast(connected)
  if (retry !== null) clearTimeout(retry)
  retry = connected ? null : setTimeout(reconnect, 3000)
})
if (window.location.pathname === "/ci-integration-callback") {
  const args=new URLSearchParams(location.search)
  const state=args.get("state") ?? ""
  const code=args.get("code") ?? undefined
  const rawId=args.get("installation_id")
  const installation_id=rawId ? Number(rawId) : undefined
  // Remove provider credentials from the browser address before any API call.
  history.replaceState(null,"","/#/integrations")
  try {
    if (!state || args.has("error")) throw new Error("Application authorization was cancelled or expired.")
    const result=await api.finishIntegration({state,code,installation_id})
    if (result.url) continueIntegration(result)
    else showToast("Application connected.")
  } catch (error) {
    showToast(error instanceof Error ? error.message : "Application authorization failed.",{tone:"error"})
  }
}
Gate.mount("#app", { api })
