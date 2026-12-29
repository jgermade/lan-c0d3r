# lan-c0d3r: milestones (2026-12-29)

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

**Session file drops (2026-12-23).** Extend the remote-files milestone with explicitly selected binary uploads to private temporary directories on registered machine sessions; separate from arbitrary path edits. Test bytes, authorization, no overwrite and native Windows ACLs.

**Native Windows targets (2026-12-21).** OpenSSH and PowerShell, read-only SFTP, native CLI launchers and an optional manually started ConPTY owner. Verify reconnection on Windows. Publish signed native x64/ARM64 helper assets and install the matching helper on explicit request; the user starts the persistent runner manually. Defer writable workspaces until the working directory and atomic replacement can be guaranteed.

**Remote files (2026-12-20).** Browse a machine's home through authenticated
SFTP. Open a tmux pane's current folder in the embedded Monaco editor, with
revision checks for explicit saves to existing text files. Verify directory
boundaries, read-only machine access and stale saves with the SSH test server.
See record `2026-12-20.remote-files`.

Details for each milestone in [`overview.md`](./overview.md). Each milestone ends with
every command in [`STACK.md`](../../STACK.md) passing, and its record in `RECORD/`
updated. Before M5, the server listened on `127.0.0.1` only. Milestone numbers are
names: M6 ran right after M5, on request, and M11 runs after M6 (see the schedule).

M0–M6 are implemented and verified in the sandbox; their "done when" on the real
hardware is still to be checked, after the first pre-release (record
`2026-12-17.hardware-checks` lists the steps and the checks). M5's tunnel was also checked against a real intergate
(record `2026-12-17.m5-access`), and M6's installer under a real systemd (record
`2026-12-17.m6-installer`). The Makefile and the build and release workflows came
ahead of M6, on request (record `2026-12-17.make-and-workflows`). Installing tmux with
the machine's Homebrew was added to M2/M3's machine card on 2026-12-18, on request,
and "Check now" now detects again once SSH is set up (record `2026-12-18.install-tmux`).

## M0: Scaffolding and static server

- Cargo workspace with the `lan-coders` binary; `ui/` with Vite, TypeScript and jq79
  (`jq79({ safeEval: true })`), and a placeholder page.
- `build.rs` embeds `ui/dist`: a strong ETag (sha256 of the content) and `.br`/`.gz`
  variants per file.
- Static server:
  - `/assets/*` (hashed names): `Cache-Control: public, max-age=31536000, immutable`.
  - HTML and other unhashed files: `Cache-Control: no-cache` + `ETag`.
  - `/api/*`: `Cache-Control: no-store`.
  - `If-None-Match` per RFC 9110 (lists, `*`, weak comparison); a 304 has no body but
    keeps `ETag` and `Cache-Control`.
  - Encoding chosen from `Accept-Encoding` (br, then gzip, then identity), with
    `Vary: Accept-Encoding` and one ETag per variant.
  - `HEAD`; correct `Content-Type` and `Content-Length`; CSP and `nosniff` on HTML.
  - SPA fallback to `index.html` for page routes; a missing `/assets/*` file is a 404.
- CI: every command in STACK.md, on pull requests.
- Cross-compiled `aarch64-unknown-linux-musl` build, started on the real Pi.

**Done when** the tests cover 200 with ETag, 304 on revalidation, immutable assets,
encoding negotiation, `HEAD` and the 404 for missing assets, and the binary serves the
page on the Pi.

## M1: Registry and Wake-on-LAN

- SQLite schema with migrations; machine CRUD in the API and the UI.
- Magic packet to the subnet broadcast and `255.255.255.255`, UDP port 9 (both
  configurable).
- Status probe: TCP connect to port 22, shown live in the UI.
- MAC address suggested from the gateway's neighbor table after a probe.
- Power methods as an abstraction; Wake-on-LAN is the only one needed (Macs from sleep,
  N100s from shutdown).
- Setup guide for the machines: Wake-on-LAN on the Macs (`pmset womp 1`, `autorestart
  1`, never shut down) and the N100s (firmware, ErP off, NIC setting persisted); DHCP
  reservations for every machine and the gateway; a dedicated non-admin user; Remote
  Login on the Macs, keeping SSH password authentication (needed to unlock FileVault),
  and `openssh-server` on the N100s.

**Done when** an N100 wakes from shutdown and a Mac mini from sleep, sent from the Pi
on Wi-Fi, and the UI shows them coming online.

## M2: SSH and capability detection

- A key pair per machine, made at registration. The UI shows a one-line command, with
  a copy button, that adds its `from=…,restrict,pty` line to `authorized_keys`.
- Host key pinning after the user confirms the fingerprint (the UI shows the command
  that prints it on the machine); a mismatch blocks the machine.
- Key rotation, and removal of lan-coders' own line when a machine is removed.
- Remote command helper with validation and shell quoting (STACK.md invariant 11).
- Detection: OS, architecture, tmux, Colima and its Docker context, agent CLIs, and
  their paths on macOS (Homebrew is not on a non-interactive SSH `PATH`).
- Check that `colima start` works over SSH on a Mac with no GUI login (after a reboot).
- Sleep action over SSH (`pmset sleepnow` on macOS; `systemctl suspend` on Linux where
  the user's sudoers allows it).
- Added 2026-12-18: Homebrew on Linux (`/home/linuxbrew/.linuxbrew`) in detection;
  "Install tmux with Homebrew" on the machine's card (`brew install tmux` over SSH,
  never sudo), else the command to copy; "Check now" detects again once SSH is set up.

**Done when** both kinds of machine are enrolled, pinned and detected; a changed host key
is refused in a test; and after a rotation only the new line is left in
`authorized_keys`.

## M3: Web terminal and tmux sessions (host mode)

- WebSocket ↔ SSH PTY bridge: resize, backpressure, reconnect.
- xterm.js in a jq79 component (replaced on 2026-12-25 by our own terminal, M16).
- tmux sessions: create, list, attach, kill; strict session names.
- Settle `style-src` for xterm.js (STACK.md invariant 9).
- Added after M3: one browser tab per open terminal, which stays attached while
  another tab is in front.

**Done when** a session survives closing and reopening the browser, and two browsers can
attach to it.

## M4: Agent profiles

- Profiles as data, in the database, editable in the UI: program, arguments (with the
  session name as a placeholder), folder, environment, keep-awake, hints for sign-in and
  for Remote Control. Built-in profiles can be edited and reset.
- Built-in profiles, run interactively in tmux so the conversation is usable from the
  web terminal and from the vendor's app at once:
  - Claude Code: `claude --remote-control <session>` (checked against Claude Code 2.1);
  - Antigravity CLI: `agy --remote-control`.
- Agents start through the user's login shell, with the program's detected path and a
  UTF-8 `LANG` from detection.
- First run in the web terminal: sign-in (URL and one-time code), folder trust, enabling
  Remote Control. A "Links" list shows the URLs in the session's recent output, so they
  open with a tap.
- Session state: running, or exited with its status (tmux `remain-on-exit`); restart an
  exited agent.
- Keep-awake: the agent runs under `caffeinate -s` (macOS) or `systemd-inhibit` (Linux),
  so the machine does not sleep while it runs. Detection says which works (polkit can
  refuse Linux's sleep lock over SSH).

**Done when** both agents start from the UI on a Mac and an N100 and can be controlled
from their vendors' apps and from the web terminal, and a Mac does not sleep under a
running agent.

## M5: Access: TOTP, LAN and tunnel

- LAN listener, always on.
- First-run setup: until TOTP is enrolled, only the setup page, behind a single-use
  link; `lan-coders setup-url` prints a new one.
- TOTP: enrollment in the browser (QR code as SVG and `otpauth://` URI, confirmed with
  a code); global rate limit and lockout; no replay; server time on the login page;
  `lan-coders totp reset`.
- Devices: signed cookie, list and revoke in the UI. A fresh code for sensitive
  changes.
- Origin and Host checks.
- Tunnel, set up from the web UI:
  - built-in sish-compatible client on russh (`tcpip-forward` with `<subdomain>:80`),
    serving its SSH channels directly;
  - its own key pair: the UI shows the public key to add to the subdomain in the
    tunnel server's dashboard, and the connection state live (connecting, waiting for
    the key to be authorized, connected);
  - for intergate, the SSH endpoint and host key come from the dashboard's
    `/client.json` over HTTPS; for other sish servers, `host:port` and a fingerprint the
    user confirms;
  - key rotation: the new key is checked before the UI asks to remove the old one;
  - reconnect with backoff;
  - TOTP over the tunnel on by default; self-check warning when it is turned off.
- HTTPS on the LAN listener: a self-signed ECDSA certificate made at install; the
  installer prints its fingerprint with the setup link.

**Done when** a fresh install is set up from a phone on the LAN, the tunnel is then set
up from the UI and works through an intergate private subdomain (terminal included), the
warning shows when that subdomain is made public with TOTP off, and invariants 1 to 8
in STACK.md have tests.

## M6: Installer and releases

Moved ahead of M11 on request. Implemented and checked in the sandbox, under a real
systemd (record `2026-12-17.m6-installer`); the "done when" on a fresh Pi is pending,
and needs GitHub Pages turned on and a first pre-release.

- `setup.sh` in POSIX sh: OS and architecture detection, download, `SHA256SUMS` check,
  trial run before replacing anything, prompts read from `/dev/tty`, `-y`.
- Actions: `install`, `update`, `reinstall`, `uninstall`, and `uninstall --purge`
  (offers to remove lan-coders' line from every machine's `authorized_keys` first,
  through `lan-coders remove-machines`). Without an action it installs, or offers the
  others when lan-coders is already installed.
- `install` asks almost nothing: it creates the service user and a hardened systemd
  unit (`Type=notify`), keeps data in `/var/lib/lan-coders`, starts the service and
  prints the setup link (with `<hostname>.local` and the IP address).
- `update` keeps a copy of the binary and the data, and puts them back if the new
  version does not start.
- Release workflow: `linux-arm64` and `linux-amd64` archives, `SHA256SUMS`, build
  provenance attestation. Done ahead of M6 (`.github/workflows/release.yml`); M6 adds
  `setup.sh` to each release and to GitHub Pages
  (`https://jgermade.github.io/lan-coders/setup.sh`), which downloads those archives.
- `make test-setup`, also a job of the build workflow: install, update, rollback,
  checksum and version refusals, uninstall and purge, under systemd.

**Done when** `curl -fsSL …/setup.sh | sh` installs a pre-release on a fresh Pi and
prints a working setup link, and update, reinstall and uninstall work on it.

## M11: Remote screen (VNC)

Runs after M6. Needs, when it starts: approval of noVNC as a dependency, and of the
change to security invariant 10.

- Bridge: WebSocket ↔ SSH `direct-tcpip` channel to `127.0.0.1:5900` on the machine,
  with the same Origin checks, limits and logging as the terminal.
- The machine's key line allows forwarding to that port only (`permitopen`); existing
  machines get the new line through key rotation.
- noVNC in a browser tab next to the terminals: scaling, clipboard (text), keyboard on
  phones.
- Setup guide:
  - Macs: Screen Sharing on, for the agent user; the firewall; a dummy HDMI plug for a
    real resolution;
  - N100s: a VNC server bound to `127.0.0.1` (wayvnc, GNOME Remote Desktop or x11vnc,
    depending on the desktop) on the dummy HDMI's display.
- VNC credentials are typed in the browser and never stored.

**Done when** a Mac's and an N100's desktops are usable from a phone through the tunnel,
nothing new listens on the N100's LAN interface, and the bandwidth through the Pi is
measured.

OpenCode is an additional M4 agent profile (2026-12-22), using the existing
interactive host terminal and optional Windows helper. Its container runtime
support remains part of M7. GitHub Copilot CLI (2026-12-29) is another, on the same terms.

## Local gateway terminal (2026-12-22)

A private, socket-activated PTY broker runs under a separate unprivileged Linux
user. Host overview opens it without enrollment or SSH, with the existing
optional passkey and device revocation checks. Installer and gateway API tests
cover isolation and lifetime; verify on Raspberry Pi hardware before relying
on it. Remote machines still use SSH.

## M7: Containers with Colima, accounts and workspaces (MVP)

Runs after M11, or before it if M11's approvals are not given. Check first, on a Mac
mini: Colima started over SSH after a reboot, with nobody logged in at the screen
(record `2026-12-17.hardware-checks`, section M2).

- Runtime abstraction; `DockerCompatible` backend through `docker --context colima`, on
  the Macs and the N100s (on Linux, Colima runs a QEMU/KVM VM).
- lan-coders starts Colima on demand over SSH when it is not running.
- Base image (git, tmux and the supported coding agents, including OpenCode and GitHub Copilot CLI), built on each machine for its
  architecture.
- Accounts as credential volumes; workspaces as long-lived containers with a workspace
  volume and limits; sessions as tmux inside them.
- Container hardening (STACK.md invariant 12). Containers become the default mode.

**Done when** two accounts run agents side by side on a Mac and on an N100, neither sees
the other's files, the hardening flags are checked in tests, and v0.1.0 (the MVP) is
released.

## M8: Apple container backend

- `AppleContainer` backend for the `container` CLI (macOS 26).
- Same accounts, workspaces and sessions as M7; check that it works over
  non-interactive SSH.

**Done when** the M7 scenario passes with Apple container.

## M9: Kiri backend

- `docker --context kiri` through `DockerCompatible`, on the Macs and the N100s.
- Check how the 60-second idle sleep affects long-running agents; never use
  `kiri share`, and warn when the machine has anything shared.

**Done when** the M7 scenario passes with Kiri.

## M10: Measure and harden

- Benchmark script on the Mac mini M4: memory with 3–4 agents, `git clone`, a build;
  Colima, Apple container and Kiri.
- Container egress limits: internet yes, LAN no (in the Colima VM first).
- Audit log of actions (who: device; what; when).

**Done when** the measurements are in a record, the egress limits are tested, and v0.2.0
is released.

## M14: Optional CI runners

- GitHub Actions first: per-machine explicit enable, status, drain and revoke;
  JIT one-job slots with a fresh container or dedicated native template.
- Trusted private scopes, scoped in-memory credentials, pinned SSH, fresh TOTP,
  no host Docker socket or mounts.
- GitLab CI: private gitlab.com project, protected/tagged one-job slots, Docker
  and dedicated native execution; pause then drain.
- Gitea Actions: private repository on an explicit HTTPS instance, ephemeral
  Docker/native runners; four-column provider panel like Sessions.
- Forgejo Actions: private HTTPS repository, queue/handle-targeted ephemeral
  dispatch, official manager image or Linux native binary; fills fourth card.
- Application-based authentication: GitHub App Manifest and verified
  installations, GitLab and Gitea scoped OAuth/PKCE, Forgejo 16+ Authorized
  Integrations with short-lived JWTs and a public verification key. Retain the
  manual scoped access token alternative. Verify live provider authorization,
  refresh, registration, drain and revoke on the test hardware.
- Later: self-managed GitLab instances, other providers (Buildkite), queue-based
  WoL and suspension.

**Done when** configuration, lifecycle and security checks pass in tests, and
a trusted private workflow runs on a registered real machine in each mode.

## M15: Tunnel passkeys

- Passkey sign-in over the tunnel with passgate, one fixed user, LAN unchanged.
- Three tunnel modes: passkey, TOTP (default) or off.
- Phases, risks and decisions in [`tunnel-passkeys.md`](./tunnel-passkeys.md).

**Done when** the subdomain is public, a stranger sees only the sign-in page and cannot
lock anyone out, and a phone outside the LAN signs in with a passkey.

## Schedule

```mermaid
gantt
    title lan-c0d3r milestones (2026-12-29)
    dateFormat YYYY-MM-DD
    excludes weekends
    section Done, hardware checks pending
    M0 to M3                           :done, d0, 2026-12-16, 1d
    M4 Agents                          :done, e1, 2026-12-17, 1d
    M5 Access, LAN and tunnel          :done, f1, 2026-12-17, 1d
    Makefile, build and release workflows :done, b1, 2026-12-17, 1d
    M6 setup.sh, systemd unit, Pages   :done, g1, 2026-12-17, 1d
    section First release, hardware checks
    Merge, Pages, pre-release v0.0.1   :r1, 2026-12-18, 1d
    Checks on the hardware, M0 to M6   :r2, after r1, 3d
    section M11 Remote screen
    VNC bridge over SSH                :l1, 2026-12-18, 2d
    noVNC tab and setup guide          :l2, after l1, 3d
    section M7 Colima
    Runtime abstraction and image      :h1, after l2, 3d
    Accounts, workspaces, sessions     :h2, after h1, 5d
    v0.1 MVP                           :milestone, v01, after h2, 0d
    section M8 Apple container
    AppleContainer backend             :i1, after h2, 5d
    section M9 Kiri
    Kiri through DockerCompatible      :j1, after i1, 3d
    section M14 CI runners
    GitHub JIT integration and UI     :ci1, 2026-12-22, 2d
    GitLab project integration        :ci2, after ci1, 2d
    Gitea and provider cards           :ci3, after ci2, 2d
    Forgejo queue integration          :ci4, after ci3, 2d
    Real hardware checks and other CI :ci5, after ci4, 3d
    section M10 Hardening
    Benchmarks on the Mac mini M4      :k1, after j1, 2d
    Egress limits and audit log        :k2, after k1, 3d
    v0.2                               :milestone, v02, after k2, 0d
    section M15 Tunnel passkeys
    passgate, server side and UI       :p1, 2026-12-25, 3d
    Checks, then a public subdomain    :p2, after p1, 2d
    section M16 Own terminal
    Emulator, drawing, typing, scroll  :t1, 2026-12-25, 1d
    Checks on a phone, Mac and Safari  :t2, after t1, 3d
```
