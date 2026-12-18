import "./theme.css"
import Gate from "./Gate.html"
import { createApi } from "./api"

Gate.mount("#app", { api: createApi() })
