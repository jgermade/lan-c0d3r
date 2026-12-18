import "./theme.css"
import Gate from "./Gate.html"
import { createApi } from "./api"

try {
  const saved = window.localStorage.getItem("lan-c0d3r.theme")
  if (saved === "light" || saved === "dark") {
    document.documentElement.setAttribute("data-theme", saved)
  }
} catch {
  // Storage unavailable.
}

Gate.mount("#app", { api: createApi() })
