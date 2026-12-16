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
| Mac mini M4 (one or more) | Agent host | macOS. Wakes by magic packet from sleep only, not from shutdown. |
| Intel N100 mini PC (one or more) | Agent host | Linux. Wake-on-LAN from shutdown, if the firmware and NIC allow it. |

All machines share one L2 network. Agent hosts are wired (Wake-on-LAN needs Ethernet).

## Architecture

```mermaid
flowchart LR
    subgraph Internet
        B1["Browser, anywhere"] -->|HTTPS| G["intergate or sish<br/>(private subdomain)"]
    end
    subgraph LAN
        B2["Browser on the LAN"] -->|"HTTP(S) + TOTP"| P
        G <-.->|"SSH tunnel, opened by the Pi"| P
        P["lan-coders<br/>Raspberry Pi Zero 2 W"]
        P -->|"Wake-on-LAN, SSH"| M["Mac mini M4<br/>Colima, Apple container, Kiri"]
        P -->|"Wake-on-LAN, SSH"| N["N100, Linux<br/>Docker-compatible engine"]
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
| Machine | A target host: address, MAC, SSH user, pinned host key, OS and architecture, power method, detected runtimes and agent CLIs. |
| Account | An agent identity (for example `claude-work`) on one machine: a volume holding that account's credentials. |
| Workspace | A long-lived container on a machine: one account, one workspace volume (the repository), resource limits, an image. |
| Agent profile | Data, not code: how to start an agent (command template, remote-control flags, login hints). |
| Session | A tmux session inside a workspace (or on the host in host mode) running one agent profile. |
| Device | A browser that passed TOTP: signed cookie, last use, revocable. |

## Key decisions

| Decision | Why |
| --- | --- |
| Rust, single static binary, cross-compiled | Small footprint on 512 MB; nothing to install besides the binary. |
| Agentless (SSH only) | Nothing to deploy or update on targets. |
| Containers by default, host mode kept | Isolate agents from the host and run several accounts on one host; host mode for native toolchains such as Xcode. |
| tmux inside the container | The session lives in the isolated environment, and survives a closed browser. |
| Runtimes: Colima, then Apple container, then Kiri | User's order. Colima and Kiri share the Docker-compatible backend; Apple container has its own. |
| UI: Vite + TypeScript + jq79 with `safeEval` | Small bundle; strict CSP without `'unsafe-eval'`. |
| Embedded static server with ETags, 304, immutable hashed assets, precompressed `.br`/`.gz` | Fast reloads, and no compression work on the Pi's CPU. |
| No user accounts; TOTP instead | It replaces the pairing link that was proposed first: a new device only needs the authenticator app. |
| `setup.sh` only installs; setup happens in the web UI | The installer asks almost nothing and prints a single-use setup link. TOTP is enrolled in the browser, and the tunnel is set up from the UI over the LAN, with live status. |
| The LAN listener is always on, with TOTP | It is the way in before there is a tunnel, and the way back in when the tunnel fails. |
| Tunnel: TOTP on by default, can be turned off for the tunnel only | Behind intergate's private access a second code may be unwanted. With TOTP off and the tunnel found open, the UI warns but does not block (user's decision). |
| A fresh TOTP code for sensitive changes | Changing the tunnel, turning TOTP off or resetting it needs more than a stolen cookie. |
| Built-in sish-compatible tunnel client (russh) | Works with intergate and with sish; no autossh or other client to install. |
| One-line `setup.sh`, like Homebrew's and intergate's | Install, update, reinstall and uninstall, verifying every download. |

## Scope

In scope for v0.1 (M0–M6): machines, Wake-on-LAN, SSH, web terminal, tmux sessions in
host mode, agent profiles, LAN access with TOTP, the tunnel set up from the web,
installer and releases.

In scope for v0.2 (M7–M10): containers by default with Colima, then Apple container
and Kiri, accounts and workspaces, measurements, container egress limits.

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
    v0.1                               :milestone, v01, after m6, 0d
    section Containers
    M7 Colima, accounts, workspaces    :m7, after m6, 8d
    M8 Apple container backend         :m8, after m7, 5d
    M9 Kiri backend                    :m9, after m8, 3d
    section Hardening
    M10 Measure and harden             :m10, after m9, 5d
    v0.2                               :milestone, v02, after m10, 0d
```

## External dependencies

- A deployed intergate (or sish) server with a domain, for the tunnel.
- macOS 26 on the Macs, for the Apple container backend.
- Colima, Apple container or Kiri, and the agent CLIs, installed by the user on each
  target. lan-coders detects them and does not install them.
- Accounts for Claude Code and Antigravity.

## Risks

| Risk | Mitigation |
| --- | --- |
| Macs don't wake from shutdown by magic packet | Keep them asleep with "Wake for network access" on; a smart-plug power method if needed (open question 2). |
| N100 loses Wake-on-LAN after shutdown (ErP, NIC settings not persisted) | Setup checklist in the docs; verify on the real machines in M1. |
| Magic packets from the Pi on Wi-Fi don't reach wired hosts | Send to the subnet broadcast and `255.255.255.255`; test on the real LAN in M1. |
| The Pi's CPU and memory | Cross-compiled release binary, precompressed assets, bounded number of SSH sessions. |
| No user accounts: a tunnel left public, or brute force on TOTP | Self-check warning; global TOTP rate limit with lockout; Origin and Host checks. |
| Locked out after a bad tunnel change | The LAN listener stays on; `lan-coders totp reset` and `setup-url` on the gateway. |
| The LAN listener is plain HTTP: codes and cookies travel unencrypted on the LAN | Codes are single-use; optional TLS (open question 5). |
| No real-time clock on the Pi: TOTP fails before NTP sets the clock | Show server time on the login page; one step of tolerance; document NTP. |
| Container runtimes misbehave over non-interactive SSH (PATH, keychain, launchd) | Capability detection in M2; documented fixes per runtime. |
| Apple container is young, has its own CLI and no Compose | Own backend, after Colima; measured in M10. |
| Kiri is pre-1.0, its VM sleeps after 60 s idle, and `kiri share` publishes ports | Verify idle behavior in M9; never use `kiri share` (STACK.md boundary). |
| Agent CLIs change their remote-control flags | Agent profiles are data, editable without a release. |
| Containers can still reach the LAN | Egress limits in M10, Linux first. |

## Open questions

1. N100: Docker Engine or Kiri on Linux?
2. Macs: kept asleep, or shut down? (Shut down needs a smart-plug power method.)
3. Are the Macs on macOS 26 (needed by Apple container)?
4. Is intergate already deployed with a domain?
5. Optional TLS (self-signed) on the LAN listener: v0.1 or later? It matters more now that
   the LAN listener is always on.
