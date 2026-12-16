import { defineConfig } from "vite"
import { jq79 } from "jq79/vite"

// The build is embedded in the lan-coders binary (crates/lan-coders/build.rs).
// Everything under assets/ must have a content hash in its name: the server
// serves that directory as immutable.
export default defineConfig({
  // safeEval: no 'unsafe-eval' needed, so the page runs under
  // `script-src 'self'; style-src 'self'` (STACK.md, Content Security Policy).
  plugins: [jq79({ safeEval: true })],
  build: {
    target: "es2022",
    assetsDir: "assets",
  },
  server: {
    // `npm run dev` talks to a lan-coders server running on its default address.
    proxy: { "/api": "http://127.0.0.1:8080" },
  },
})
