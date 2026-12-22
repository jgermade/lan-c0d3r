import "./theme.css"
import Gate from "./Gate.html"
import { createApi } from "./api"
import { showConnectionToast } from "./toast"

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
Gate.mount("#app", { api })
