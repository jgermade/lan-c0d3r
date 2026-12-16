# lan-coders: plan overview (2026-12-16)

First plan for the project. Design decisions and the evidence behind them are in
`RECORD/2026-12-16.project-design`; project rules are in [`STACK.md`](../../STACK.md).
Milestone details are in [`milestones.md`](./milestones.md).

## Goal

Manage the coding-agent machines of a home LAN from one web UI served by a Raspberry Pi
Zero 2 W:

- register machines and connect to them over SSH;
- wake them with Wake-on-LAN;
- run Claude Code and Antigravity CLI sessions in tmux, isolated in containers (one per
  account and workspace) or directly on the host;
- use it from the LAN, or from anywhere through a sish-compatible tunnel such as
  intergate.

## Scenario

| Machine | Role | Notes |
| --- | --- | --- |
| Raspberry Pi Zero 2 W | Gateway: runs lan-coders | 4× Cortex-A53, 512 MB RAM, Wi-Fi, no real-time clock. Raspberry Pi OS Lite 64-bit. |
| Mac mini M4 (one or more) | Agent host | macOS 26. Kept asleep, never shut down: a magic packet wakes it from sleep only. Colima. |
| Intel N100 mini PC (one or more) | Agent host | Linux. Wake-on-LAN from shutdown, if the firmware and NIC allow it. Colima (QEMU/KVM VM). |

All machines share one L2 network. Agent hosts are wired (Wake-on-LAN needs Ethernet).

## Architecture

```mermaid
flowchart LR
    subgraph Internet
        B1["Browser, anywhere"] -->|HTTPS| G["intergate or sish<br/>(private subdomain)"]
    end
    subgraph LAN
        B2["Browser on the LAN"] -->|"HTTPS + TOTP"| P
        G <-.->|"SSH tunnel, opened by the Pi"| P
        P["lan-coders<br/>Raspberry Pi Zero 2 W"]
        P -->|"Wake-on-LAN, SSH"| M["Mac mini M4<br/>Colima; later Apple container, Kiri"]
        P -->|"Wake-on-LAN, SSH"| N["N100, Linux<br/>Colima; later Kiri"]
        M --> CM["container per account and workspace<br/>tmux: claude / agy"]
        N --> CN["container per account and workspace<br/>tmux: claude / agy"]
    end
```

- **One binary on the gateway:** embedded UI, REST and WebSocket API, SQLite, Wake-on-LAN,
  SSH client, sish-compatible tunnel client, first-run setup page.
- **Agentless targets:** they only need SSH, tmux, a container runtime and the agent
  CLIs.
- **Sessions:** a long-lived container per (account, workspace) runs tmux; each session
  is a tmux session running an agent in remote-control mode. The web terminal is
  xterm.js ↔ WebSocket ↔ SSH PTY ↔ `docker exec -it … tmux attach`.
- **Remote control:** the agents' own remote-control features (Claude app, Antigravity)
  work through their vendors' services. lan-coders is the launcher, the terminal and
  the power switch.

## Domain model

| Entity | What it is |
| --- | --- |
| Machine | A target host: address, MAC, SSH user, its own key pair, pinned host key, OS and architecture, power method, detected runtimes and agent CLIs. |
| Account | An agent identity (for example `claude-work`) on one machine: a volume holding that account's credentials. |
| Workspace | A long-lived container on a machine: one account, one workspace volume (the repository), resource limits, an image. |
| Agent profile | Data, not code: how to start an agent (command template, remote-control flags, login hints). |
| Session | A tmux session inside a workspace (or on the host in host mode) running one agent profile. |
| Device | A browser that passed TOTP: signed cookie, last use, revocable. |
| Tunnel | The tunnel server and subdomain, its own key pair, the server's pinned host key, and whether TOTP applies over it. |

## Key decisions

| Decision | Why |
| --- | --- |
| Rust, single static binary, cross-compiled | Small footprint on 512 MB; nothing to install besides the binary. |
| Agentless (SSH only) | Nothing to deploy or update on targets. |
| Containers by default, host mode kept | Isolate agents from the host and run several accounts on one host; host mode for native toolchains such as Xcode. |
| tmux inside the container | The session lives in the isolated environment, and survives a closed browser. |
| Runtimes: Colima on every machine for the MVP; then Apple container (Macs), then Kiri (Macs and N100) | User's choice and order. One runtime everywhere keeps the MVP small. Colima and Kiri share the Docker-compatible backend; Apple container has its own. |
| UI: Vite + TypeScript + jq79 with `safeEval` | Small bundle; strict CSP without `'unsafe-eval'`. |
| Embedded static server with ETags, 304, immutable hashed assets, precompressed `.br`/`.gz` | Fast reloads, and no compression work on the Pi's CPU. |
| HTTPS on the LAN listener, with a self-signed certificate made at install | A device cookie gives full control of every machine, and the setup link carries a token: neither should travel in plain text. Also gives the page a secure context (clipboard). Daily use can go through the tunnel, which has a real certificate. |
| No user accounts; TOTP instead | It replaces the pairing link that was proposed first: a new device only needs the authenticator app. |
| `setup.sh` only installs; setup happens in the web UI | The installer asks almost nothing and prints a single-use setup link. TOTP is enrolled in the browser, and the tunnel is set up from the UI over the LAN, with live status. |
| The LAN listener is always on, with TOTP | It is the way in before there is a tunnel, and the way back in when the tunnel fails. |
| Tunnel: TOTP on by default, can be turned off for the tunnel only | Behind intergate's private access a second code may be unwanted. With TOTP off and the tunnel found open, the UI warns but does not block (user's decision). |
| A fresh TOTP code for sensitive changes | Changing the tunnel, turning TOTP off or resetting it needs more than a stolen cookie. |
| Built-in sish-compatible tunnel client (russh) | Works with intergate and with sish; no autossh or other client to install. |
| One SSH key pair per destination: each machine, and the tunnel | Revoke or rotate one without touching the others. The user pastes the public key; lan-coders never handles passwords. |
| `authorized_keys` lines with `from="<gateway>",restrict,pty` | A copied key is useless from another address, and cannot forward the agent, ports or X11. |
| A dedicated non-admin user on each machine | Colima and the agents never run as the user's own account, with its keys and keychain. |
| The tunnel's host key from intergate's `/client.json` | Trust comes from the dashboard's real certificate; no fingerprint to compare. |
| One-line `setup.sh`, like Homebrew's and intergate's | Install, update, reinstall and uninstall, verifying every download. |

## Scope

**MVP, v0.1 (M0–M7):** machines, Wake-on-LAN, SSH, web terminal, tmux sessions, agent
profiles, LAN access with TOTP, the tunnel set up from the web, installer and releases,
and containers by default with Colima on the Macs and the N100s (accounts and
workspaces).

**v0.2 (M8–M10):** Apple container on the Macs, Kiri on the Macs and the N100s,
measurements, container egress limits.

Not in scope: user accounts or roles; installing anything on targets; Windows targets;
storing agent credentials on the gateway; a hosted service.

## Schedule

Estimates in working days, starting 2026-12-17.

```mermaid
gantt
    title lan-coders plan (2026-12-16)
    dateFormat YYYY-MM-DD
    excludes weekends
    section Foundation
    M0 Scaffolding and static server   :m0, 2026-12-17, 5d
    section Machines
    M1 Registry and Wake-on-LAN        :m1, after m0, 4d
    M2 SSH and capability detection    :m2, after m1, 5d
    section Sessions
    M3 Web terminal and tmux           :m3, after m2, 6d
    M4 Agent profiles                  :m4, after m3, 3d
    section Access and install
    M5 Access with TOTP, LAN, tunnel   :m5, after m4, 7d
    M6 Installer and releases          :m6, after m5, 4d
    section Containers
    M7 Colima, accounts, workspaces    :m7, after m6, 8d
    v0.1 MVP                           :milestone, v01, after m7, 0d
    M8 Apple container backend         :m8, after m7, 5d
    M9 Kiri backend                    :m9, after m8, 3d
    section Hardening
    M10 Measure and harden             :m10, after m9, 5d
    v0.2                               :milestone, v02, after m10, 0d
```

## External dependencies

- An intergate server for the tunnel: the user's own gate is already deployed.
- macOS 26 on the Macs (already there): needed by Apple container, and lets FileVault
  be unlocked over SSH after a restart.
- Colima, Apple container or Kiri, and the agent CLIs, installed by the user on each
  target. lan-coders detects them and does not install them.
- Accounts for Claude Code and Antigravity.

## Risks

| Risk | Mitigation |
| --- | --- |
| Macs don't wake from shutdown by magic packet | Kept asleep, never shut down (`pmset womp 1`); `autorestart 1` after a power cut; FileVault unlocked over SSH by hand after a restart. Setup guide in M1. |
| A Mac goes to sleep while an agent is working | lan-coders keeps the machine awake while it has active sessions (`caffeinate` on macOS, `systemd-inhibit` on Linux), in M4. |
| After a reboot, Colima has to start without a GUI login on the Macs | Verify early (M2); lan-coders starts the runtime on demand over SSH. |
| N100 loses Wake-on-LAN after shutdown (ErP, NIC settings not persisted) | Setup checklist in the docs; verify on the real machines in M1. |
| Magic packets from the Pi on Wi-Fi don't reach wired hosts | Send to the subnet broadcast and `255.255.255.255`; test on the real LAN in M1. |
| The Pi's CPU and memory | Cross-compiled release binary, precompressed assets, bounded number of SSH sessions. |
| No user accounts: a tunnel left public, or brute force on TOTP | Self-check warning; global TOTP rate limit with lockout; Origin and Host checks. |
| Locked out after a bad tunnel change | The LAN listener stays on; `lan-coders totp reset` and `setup-url` on the gateway. |
| The gateway's address changes and `from=` rejects every key | DHCP reservation for the gateway too; rotation issues new lines. |
| The LAN certificate is self-signed: browsers warn on each new device | Fingerprint printed by the installer to check it once; daily use can go through the tunnel, which has a real certificate. |
| No real-time clock on the Pi: TOTP fails before NTP sets the clock | Show server time on the login page; one step of tolerance; document NTP. |
| Container runtimes misbehave over non-interactive SSH (PATH, keychain, launchd) | Capability detection in M2; documented fixes per runtime. |
| Apple container is young, has its own CLI and no Compose | Own backend, after Colima; measured in M10. |
| Kiri is pre-1.0, its VM sleeps after 60 s idle, and `kiri share` publishes ports | Verify idle behavior in M9; never use `kiri share` (STACK.md boundary). |
| Agent CLIs change their remote-control flags | Agent profiles are data, editable without a release. |
| Containers can still reach the LAN | Egress limits in M10, in the Colima VM first. |

## Open questions

All design questions were answered on 2026-12-16 (see the record): Colima on the
N100s now and Kiri later; Macs kept asleep and woken by magic packet; Macs on macOS 26;
intergate already deployed; HTTPS with a self-signed certificate on the LAN listener.

Still pending: approval of the dependency list in `STACK.md`, needed to start M0.
