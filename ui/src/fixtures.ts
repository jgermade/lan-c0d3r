// Test data: API responses as the server sends them.

export const machineJson = (changes: Record<string, unknown> = {}) => ({
  id: 1,
  name: "mac-mini-1",
  host: "192.168.1.20",
  ssh_port: 22,
  ssh_user: "coder",
  mac: null,
  power_method: "wol",
  wol_target: null,
  wol_port: null,
  created_at: 1,
  updated_at: 2,
  status: {
    state: "unknown",
    checked_at: null,
    latency_ms: null,
    address: null,
    ssh_banner: null,
    detail: null,
    seen_mac: null,
    waking: false,
  },
  ...changes,
})
