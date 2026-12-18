import { defineConfig } from "vite"
import { jq79 } from "jq79/vite"

// The lan-coders server `npm run dev` talks to: its LAN listener, run with
// `--listen 127.0.0.1:8443` (STACK.md, Commands).
const SERVER = "https://localhost:8443"

// The part of Vite's proxy used below. The UI has no Node types, so this
// file declares what it touches instead.
interface ProxyRequestEvents {
  on(
    // proxyReqWs: the same, for WebSocket upgrades (terminals).
    event: "proxyReq" | "proxyReqWs",
    listener: (
      proxyReq: { setHeader(name: string, value: string): void },
      req: { headers: Record<string, string | string[] | undefined> },
    ) => void,
  ): void
}

// The build is embedded in the lan-coders binary (crates/lan-coders/build.rs).
// Everything under assets/ must have a content hash in its name: the server
// serves that directory as immutable.
export default defineConfig({
  // safeEval: no 'unsafe-eval' needed, so the page runs under
  // `script-src 'self'` (STACK.md, Content Security Policy).
  plugins: [jq79({ safeEval: true })],
  // Vite's dependency scan starts from every .html file and cannot load jq79
  // components (`?jq79`): it would log a failed build on each start. The only
  // npm packages the pages import are listed instead.
  optimizeDeps: {
    noDiscovery: true,
    include: ["@xterm/xterm", "@xterm/addon-fit", "@novnc/novnc"],
  },
  build: {
    target: "es2022",
    assetsDir: "assets",
  },
  server: {
    proxy: {
      "/api": {
        target: SERVER,
        changeOrigin: true,
        // Its certificate is self-signed.
        secure: false,
        ws: true,
        // The server refuses state changes from other origins. Requests from
        // the dev page itself are re-labelled as the server's own; anything
        // else keeps its Origin and is refused, as it would be in production.
        configure: (proxy) => {
          const events = proxy as unknown as ProxyRequestEvents
          for (const event of ["proxyReq", "proxyReqWs"] as const) {
            events.on(event, (proxyReq, req) => {
              const origin = req.headers.origin
              if (origin && origin === `http://${req.headers.host}`) {
                proxyReq.setHeader("origin", SERVER)
              }
            })
          }
        },
      },
    },
  },
})
