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
  ssh: { state: "needs_host_key", key_verified_at: null, capabilities: null, tmux_install: null },
  ...changes,
})

/** What detection reports for a Mac mini. */
export const capabilitiesJson = (changes: Record<string, unknown> = {}) => ({
  detected_at: 100,
  os: "macos",
  os_name: "macOS",
  os_version: "26.1",
  kernel: "25.0.0",
  arch: "arm64",
  hostname: "mini.local",
  user: "coder",
  admin: false,
  shell: "/bin/zsh",
  console_user: "root",
  tools: {
    tmux: { path: "/opt/homebrew/bin/tmux", version: "tmux 3.5a" },
    colima: { path: "/opt/homebrew/bin/colima", version: "colima version 0.9.1" },
    kiri: null,
    docker: { path: "/opt/homebrew/bin/docker", version: "Docker version 28.3.0, build 38b7060" },
    claude: { path: "/Users/coder/.local/bin/claude", version: "2.0.31 (Claude Code)" },
    agy: null,
    codex: { path: "/Users/coder/.local/bin/codex", version: "codex-cli 0.80.0" },
    brew: { path: "/opt/homebrew/bin/brew", version: "Homebrew 4.6.0" },
  },
  colima_running: false,
  docker_context: "colima",
  docker_contexts: ["colima", "default"],
  sleep: { method: "pmset", pmset: "/usr/bin/pmset" },
  locale: "en_US.UTF-8",
  keep_awake: { method: "caffeinate", caffeinate: "/usr/bin/caffeinate" },
  ...changes,
})

/** The built-in Claude Code profile. */
export const profileJson = (changes: Record<string, unknown> = {}) => ({
  id: 1,
  builtin: "claude",
  name: "Claude Code",
  program: "claude",
  args: ["--remote-control", "{session} on {machine}"],
  folder: "~",
  env: {},
  keep_awake: true,
  login_hint: "The first time, Claude Code asks you to sign in.",
  remote_hint: "Open the session named \u201c{session} on {machine}\u201d.",
  created_at: 1,
  updated_at: 1,
  ...changes,
})

export const tmuxInstallJson = (changes: Record<string, unknown> = {}) => ({
  state: "running",
  command: "/home/linuxbrew/.linuxbrew/bin/brew install tmux",
  log: "==> Fetching tmux\n",
  truncated: false,
  error: null,
  started_at: 10,
  finished_at: null,
  ...changes,
})

export const enrollmentJson = (changes: Record<string, unknown> = {}) => ({
  state: "needs_host_key",
  key_verified_at: null,
  capabilities: null,
  tmux_install: null,
  public_key: "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIKEY lan-c0d3r:0123456789ab:1",
  key_fingerprint: "SHA256:client",
  key_created_at: 1,
  line: 'from="192.168.1.2",restrict,pty ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIKEY lan-c0d3r:0123456789ab:1',
  install_command: "umask 077; mkdir -p ~/.ssh; …",
  gateway_address: "192.168.1.2",
  gateway_address_error: null,
  host_key: { pinned: null, pinned_at: null, offered: null, offered_at: null },
  fingerprint_command: "ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub",
  ...changes,
})
