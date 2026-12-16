import App from "./App.html"
import { fetchHealth } from "./api"

App.mount("#app", { loadHealth: () => fetchHealth() })
