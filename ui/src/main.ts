import App from "./App.html"
import { createApi } from "./api"

App.mount("#app", { api: createApi() })
