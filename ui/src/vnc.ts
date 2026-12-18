// Lazy-loaded noVNC RFB wrapper so the bundle stays out of the initial chunk
// until a user opens a remote screen tab. (Imports written in a jq79 component
// script are bundled statically, so the dynamic import must live in a module.)
export async function loadRfb() {
  const mod = await import("@novnc/novnc")
  return mod.default
}
