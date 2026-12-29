# lan-c0d3r: plan overview (2026-12-29)

**GitHub Copilot CLI (2026-12-29).** Detect it and add an interactive profile and Windows
runner, like OpenCode; credentials remain on the target. No Remote Control toggle (it is
`/remote on` inside Copilot) or usage integration. See record `2026-12-29.copilot-cli`.

**Our own terminal (2026-12-25, approved).** M16: xterm.js is replaced, on phones and
computers, by an emulator, drawing, typing and scrolling of our own (record
`2026-12-25.own-terminal`). Checks on a real phone, a Mac and Safari remain.

**The gateway protects its own tunnel (2026-12-24, approved).** M15: sign in over the
tunnel with a passkey, checked by passgate, so that the subdomain can be public. The LAN
keeps TOTP. The user approved the dependency and the changes to the security invariants.
See [`tunnel-passkeys.md`](./tunnel-passkeys.md).

**Uploads, Settings and phone keys (2026-12-24, released in v0.0.25 and v0.0.26).** An
upload panel with history, drops anywhere on a session, Settings with a side column, and
terminal keys above a phone's keyboard. See records `2026-12-23.session-file-drops`,
`2026-12-22.settings-tabmodal` and `2026-12-24.touch-key-bar`.

**Automatic SSH setup and login shells (2026-12-23).** Extend M2 with
a one-time password login only after exact host pinning, signed-in device
and fresh TOTP. Install the existing restricted public key, then verify
key-only authentication. Keep the manual flow. Support native Linux/macOS
and standard Windows OpenSSH accounts; detect the login shell and preserve
Fish PATH/argument semantics while using fixed POSIX scripts. Test refusal,
changed host key, duplicate prevention, key-only detection and Windows ACLs.

**Session file drops (2026-12-23).** A connected registered machine session
accepts dropped or selected files into a newly created private temporary
directory on that target (Linux/macOS and native Windows). Share the absolute
path explicitly; no arbitrary write paths, overwrite, automatic execution or
change to the isolated local gateway broker. See record
`2026-12-23.session-file-drops`.

**OpenCode (2026-12-22).** Detect it and add an interactive profile and Windows runner; credentials remain on the target. Container workspaces stay scheduled for M7. No vendor Remote Control or usage integration is added.

**Native Windows targets (2026-12-21).** OpenSSH and PowerShell, read-only SFTP, native CLI launchers and an optional manually started ConPTY owner. Verify reconnection on Windows. Defer writable workspaces until the working directory and atomic replacement can be guaranteed.

**Remote files (2026-12-20).** Browse a machine's home through authenticated
SFTP. Open a tmux pane's current folder in the embedded Monaco editor, with
revision checks for explicit saves to existing text files. Verify directory
boundaries, read-only machine access and stale saves with the SSH test server.
See record `2026-12-20.remote-files`.

Previous changes from the 2026-12-18 snapshot

- **Installing tmux is in scope,** at the user's request: on a machine without tmux,
  lan-coders runs `brew install tmux` with the machine's own Homebrew (macOS, or
  Homebrew on Linux), as its SSH user, never with sudo; without Homebrew, the UI shows
  the command to run by hand (record `2026-12-18.install-tmux`). Installing anything
  else on targets is still out of scope.
- **"Check now" detects again** what a machine has, when its SSH is set up and it
  answers, so a tool installed by hand shows up without opening the SSH panel. The
  background prober still never logs in.
- `make up` opens the setup link in the browser itself (record
  `2026-12-17.make-and-workflows`).

Changes in the 2026-12-17 snapshot, since 2026-12-16:

- **Progress:** M0–M6 are implemented and verified in the sandbox; their checks on the
  real hardware are pending (record `2026-12-17.hardware-checks`). M5's tunnel was also checked against a
  real intergate, built from its source, and M6's installer under a real systemd.
  Terminal tabs were added after M3 at the user's request; the Makefile and the build
  and release workflows ahead of M6.
- **M6 moved ahead of M11,** at the user's request. `setup.sh` is published with each
  release and on GitHub Pages (`https://jgermade.github.io/lan-coders/setup.sh`); the
  repository's owner turns Pages on once.
- **M4 settled:** agents run interactively inside tmux, so the same conversation can be
  used from the web terminal and from the vendor's app. Keep-awake wraps the agent's
  process instead of holding an SSH channel. Exit status, restart, and links taken from
  the session's output (for sign-in and Remote Control) were added.
- **New milestone M11, remote screen (VNC):** the machines' desktops in a browser tab,
  through the gateway. It runs after M6. Milestone numbers are names, not order: the
  schedule below gives the order.

Design decisions and the evidence behind them are in `RECORD/2026-12-16.project-design`
and the milestone records; project rules are in [`STACK.md`](../../STACK.md). Milestone
details are in [`milestones.md`](./milestones.md).

## Where things stand (end of 2026-12-17)

- **Code:** M0–M6 are on the branch `claude/jolly-curie-2rmaz8`, all the commits after
  `main`'s initial commit (a fast-forward). The next milestone starts on a new branch,
  from `main` once the branch is merged.
- **Before the first release,** by the repository's owner: merge the branch into
  `main` (the build workflow then runs on GitHub for the first time); turn GitHub Pages
  on (Settings → Pages → Source: "GitHub Actions"); run the Release workflow on `main`
  with `patch` and pre-release on, which makes v0.0.1.
- **Then the checks on the real hardware** for M0–M6, listed by milestone in record
  `2026-12-17.hardware-checks`, starting with installing v0.0.1 on a fresh Pi. They
  need the user and the hardware, and can run alongside the next milestone. Each
  milestone record closes when its checks pass.
- **Next milestone:** M11, if noVNC and the change to invariant 10 are approved when it
  starts; otherwise M7 first, then M11 (see the open questions).
- **In a sandbox,** `make test-setup` needs root and systemd, and shellcheck is not
  installed: record `2026-12-17.m6-installer` says how both were run.

## CI runner extension (2026-12-22)

M14 adds an optional GitHub Actions runner to each registered machine, independent
of interactive agent sessions. Start with explicit enable/drain, one-job JIT
registrations and isolated containers; native mode is opt-in for dedicated
accounts. GitLab CI follows with private gitlab.com project runners, protected
refs, Docker/native execution and provider pause. Gitea Actions follows with
private repository-level ephemeral runners on an explicitly configured HTTPS
instance, and the per-machine Runners section uses four provider columns. Forgejo
uses queue-driven, handle-targeted ephemeral registrations as the fourth provider.
Self-managed GitLab, other providers and automatic power management are later phases.
See [CI setup](../../docs/ci-runners.md).

## Goal

Manage the coding-agent machines of a home LAN from one web UI served by a Raspberry Pi
Zero 2 W:

- register machines and connect to them over SSH;
- wake them with Wake-on-LAN;
- run Claude Code and Antigravity CLI sessions in tmux, isolated in containers (one per
  account and workspace) or directly on the host, usable from the web terminal and from
  the vendors' apps;
- show a machine's desktop in the browser (VNC);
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
  CLIs. lan-coders installs only tmux with the machine's Homebrew, or the signed optional Windows session helper, when asked.
- **Sessions:** a long-lived container per (account, workspace) runs tmux; each session
  is a tmux session running an agent in remote-control mode. The web terminal is
  own terminal ↔ WebSocket ↔ SSH PTY ↔ `docker exec -it … tmux attach`, one browser tab
  per open terminal.
- **Remote screen (M11):** noVNC in a browser tab ↔ WebSocket ↔ SSH `direct-tcpip`
  channel ↔ the machine's VNC server on `127.0.0.1:5900`.
- **Remote control:** the agents' own remote-control features (Claude app, Antigravity)
  work through their vendors' services. lan-coders is the launcher, the terminal and
  the power switch.

## Domain model

| Entity | What it is |
| --- | --- |
| Machine | A target host: address, MAC, SSH user, its own key pair, pinned host key, OS and architecture, power method, detected runtimes and agent CLIs. |
| Account | An agent identity (for example `claude-work`) on one machine: a volume holding that account's credentials. |
| Workspace | A long-lived container on a machine: one account, one workspace volume (the repository), resource limits, an image. |
| Agent profile | Data, not code: how to start an agent (program, arguments, folder, environment, keep-awake, hints for sign-in and Remote Control). Built-in profiles for Claude Code, Antigravity CLI, Codex CLI, OpenCode and GitHub Copilot CLI, editable and resettable. |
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
| Agents run interactively in tmux (`claude --remote-control`, `agy --remote-control`) | The user wants to use the same conversation from the web terminal and from the vendor's app. Claude's server mode and agy's machine daemon don't run a conversation in a terminal, so they are not built in. |
| Keep-awake wraps the agent: `caffeinate -s` on macOS, `systemd-inhibit` on Linux | The assertion lasts exactly as long as the agent, and survives a gateway restart: no SSH channel to keep open. |
| Links from a session's output (`tmux capture-pane -J`) rather than a terminal add-on | Sign-in and Remote Control URLs can be opened with a tap on a phone, and no new dependency is needed. |
| Remote screen over VNC through SSH | macOS Screen Sharing is a VNC server; Linux has several. One bridge and one browser client (noVNC) serve both, and nothing new listens on the LAN. Selkies (much smoother, Linux only) was considered for later. |

## Scope

**MVP, v0.1 (M0–M7 and M11):** machines, Wake-on-LAN, SSH, web terminal, tmux sessions,
agent profiles, LAN access with TOTP, the tunnel set up from the web, the remote screen,
installer and releases, and containers by default with Colima on the Macs and the N100s
(accounts and workspaces).

**v0.2 (M8–M10):** Apple container on the Macs, Kiri on the Macs and the N100s,
measurements, container egress limits.

Not in scope: user accounts or roles; installing anything on targets but tmux (with
the machine’s Homebrew);
storing agent credentials on the gateway; a hosted service; audio on the remote screen.

## Schedule

Estimates in working days. M0–M6 were done ahead of the first plan's schedule; the
rest starts on 2026-12-18.

```mermaid
gantt
    title lan-c0d3r plan (2026-12-29)
    dateFormat YYYY-MM-DD
    excludes weekends
    section Done, hardware checks pending
    M0 to M3 and terminal tabs         :done, d0, 2026-12-16, 1d
    M4 Agent profiles                  :done, m4, 2026-12-17, 1d
    M5 Access with TOTP, LAN, tunnel   :done, m5, 2026-12-17, 1d
    M6 Installer and releases          :done, m6, 2026-12-17, 1d
    GitHub Copilot CLI profile         :done, cp1, 2026-12-29, 1d
    section First release, hardware checks
    Merge, Pages, pre-release v0.0.1   :r1, 2026-12-18, 1d
    Checks on the hardware, M0 to M6   :r2, after r1, 3d
    section Remote screen
    M11 Remote screen (VNC)            :m11, 2026-12-18, 5d
    section Containers
    M7 Colima, accounts, workspaces    :m7, after m11, 8d
    v0.1 MVP                           :milestone, v01, after m7, 0d
    M8 Apple container backend         :m8, after m7, 5d
    M9 Kiri backend                    :m9, after m8, 3d
    section Hardening
    M10 Measure and harden             :m10, after m9, 5d
    v0.2                               :milestone, v02, after m10, 0d
    section M15 Tunnel passkeys
    passgate, server side and UI       :p1, 2026-12-25, 3d
    Checks, then a public subdomain    :p2, after p1, 2d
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
| Linux refuses `systemd-inhibit`'s sleep lock to SSH sessions (polkit allows it only for local sessions by default) | Detection tests it; the UI says when a machine can only block idle, or nothing; the setup guide gives a polkit rule for the agent user. |
| Agents' first-run prompts (sign-in, folder trust, enabling Remote Control) | Answered by the user in the web terminal; lan-coders never writes the agents' settings or credentials. |
| The Pi Zero 2 W's Wi-Fi limits the remote screen | VNC's encodings are tuned for low bandwidth; the screen is for administration, not video. Measured in M11. |
| macOS Screen Sharing listens on the LAN, not only on localhost | It asks for the macOS account; the guide covers the firewall. The Linux VNC server listens on localhost only. |
| The FileVault unlock screen after a Mac restart is not reachable over VNC | Unlock over SSH first (M1 guide), then use the screen. |
| Containers can still reach the LAN | Egress limits in M10, in the Colima VM first. |

## Open questions

All design questions were answered on 2026-12-16 (see the record): Colima on the
N100s now and Kiri later; Macs kept asleep and woken by magic packet; Macs on macOS 26;
intergate already deployed; HTTPS with a self-signed certificate on the LAN listener.

Pending for M11, when it starts: approving noVNC as a dependency, and the change to
security invariant 10 (the machine's key line has to allow forwarding to
`127.0.0.1:5900` only). Without those approvals, M7 goes first and M11 after it.

Pending, raised in M2 for M5 and not done: should pinning a host key and resetting a
machine's key ask for a fresh TOTP code? It would add both to security invariant 4's
list, which needs the user's approval.
