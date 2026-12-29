# STACK.md

Project-specific rules for **lan-c0d3r**. Read [`AGENTS.md`](./AGENTS.md) first; where
the two conflict, this file wins for anything project-specific.

## What this project is

lan-c0d3r is a single Rust binary that runs on a small LAN gateway (a Raspberry Pi
Zero 2 W) and serves a web UI to:

- register LAN machines (macOS on Apple silicon, Linux on Intel N100) for SSH access;
- power them on with Wake-on-LAN;
- start, list, attach to and stop coding-agent sessions (Claude Code, Antigravity CLI,
  Codex CLI, OpenCode, GitHub Copilot CLI) in tmux, inside containers (the default) or directly on the host;
- reach all of the above from the LAN, or from anywhere through a sish-compatible SSH
  tunnel such as [intergate](https://github.com/jgermade/intergate).

Native Windows targets use OpenSSH. The user may manually run the optional
`windows-session/` ConPTY helper (Rust `windows` dependency approved 2026-12-21).
It exposes a local user-only pipe. With explicit user approval (2026-12-22), the
gateway installs the signed, version-matched Windows helper under the SSH user's
local app data; the helper owner is never started automatically.
Remote target access still goes through SSH. The gateway itself has an isolated
local PTY service (approved 2026-12-22).

Optional CI runners (approved 2026-12-22) are separate from agents: GitHub's
official one-job JIT runner is started on an SSH-verified machine, in a fresh
Linux container by default or from a separately prepared native template under
a dedicated non-administrator SSH account. The gateway only holds the scoped
API token in process memory, uses a fixed HTTPS endpoint without redirects
or proxies, and sends JIT credentials through raw SSH standard input. The
initial scope is trusted private repositories or restricted organization groups;
no automatic wake or suspend. Enable and immediate revocation require a signed-in
device and fresh TOTP. Disable drains the current one-job slot without killing it.
GitLab CI support (approved 2026-12-22) uses only private gitlab.com projects,
locked/tagged/protected runners, fixed HTTPS API and an official, manually
prepared native manager with a dedicated non-administrator SSH account. Its
Docker executor runs non-privileged jobs without host mounts or a Docker socket;
the manager uses the selected local Unix Docker daemon. Each one-job slot uses
a private temporary configuration, and Disable pauses the registration then
drains it. No runner binary or service is installed by the gateway.
Gitea Actions (approved 2026-12-22) uses only private repository-scoped ephemeral
registrations, the official manually prepared Gitea Runner 5.x, and a dedicated
non-administrator SSH account. Unlike the public providers, the user explicitly
chooses a self-hosted HTTPS origin at activation; DNS addresses are pinned,
loopback/link-local/metadata addresses denied, and only fixed repository API
paths are requested without redirects, proxies or insecure TLS. The management
credential stays on the gateway; the repository registration token travels via
SSH stdin and is removed before the runner daemon starts. Docker jobs have no
Docker socket or host mounts. One active provider per machine; the Runners
section has a column for each of the four.
Forgejo Actions (approved 2026-12-22) shares the pinned HTTPS instance policy,
but uses the modern repository queue/ephemeral runner creation API and official
`one-job --handle` command. It registers only when a matching job is queued.
Docker mode uses the inspected official Forgejo Runner image on a local Unix
Docker context; only the trusted manager container receives the daemon socket,
never job/service/action containers. Native execution is Linux-only with a
manually prepared binary. No auto wake or suspend.

Application-based CI connections (approved 2026-12-22) complement, not replace,
manual in-memory tokens. Connect in Settings → Integrations and select private
repositories in the runner setup. GitHub App Manifest/installation, GitLab
scoped OAuth/PKCE, scoped Gitea OAuth/PKCE (1.27+) and Forgejo Authorized
Integrations (16+ Generic JWT with an exact issuer/subject/audience) are the
supported application paths. The gateway uses only its existing rustls/ring and
rcgen cryptographic stack to sign short-lived JWTs. Application keys and OAuth
client and refresh credentials are persisted exclusively in the private
gateway SQLite settings, protected like existing SSH keys; access tokens are
cached in process memory, never sent to target machines. No new dependencies.
The only cross-origin form target added to the CSP is the official GitHub
manifest registration site. Callback completion is a signed-in same-origin
POST with expiring, single-use, device-bound state; the device cookie retains
SameSite=Strict. Forgejo exposes only issuer metadata and the Ed25519 public
verification key over the existing configured HTTPS origin. It has no public
token-minting API. Connecting/disconnecting requires fresh TOTP and no active
CI runner. Activation still requires fresh TOTP, verified SSH, private scope,
and explicit trust. Do not retry mutations automatically.

Automatic Intergate access renewal (approved 2026-12-22) is opt-in on safe API
reads. The gateway's CSP allows only the configured Intergate dashboard's exact
HTTPS `/__intergate/renew` path while serving the matching public tunnel host;
the LAN and other sish providers retain `connect-src 'self'`. The browser
validates that URL independently as the tunnel's parent origin and exchanges a
host-bound, one-use grant using the existing proxy authentication. It never
extends cookie lifetimes, follows cross-origin redirects, stores the grant,
or retries a mutation. Normal TOTP and device-cookie access remain unchanged.

The current plan is in the latest [`ROADMAP/`](./ROADMAP/) directory; the design
decisions behind it are in `RECORD/2026-12-16.project-design`.

## Stack

| Area | Choice |
| --- | --- |
| Server | Rust (stable, edition 2024), async on tokio |
| HTTP and WebSocket | axum |
| SSH (machines and tunnel client) | russh with russh-sftp; one ed25519 key pair per machine and one per tunnel |
| Storage | SQLite |
| UI | Vite + TypeScript + [jq79](https://github.com/jgermade/jq79) (`jq79/vite` with `safeEval`) |
| Web terminal | Our own (`ui/src/term/`): emulator, drawing, typing and scrolling. xterm.js only judges it in the tests |
| Session editor | Monaco Editor, loaded on demand from the embedded UI |
| Static assets | UI build embedded in the binary; ETags and `.br`/`.gz` variants made at build time |
| Access control | TOTP (RFC 6238), then a signed device cookie |
| TLS on the LAN listener | rustls, with a self-signed ECDSA certificate made at install |
| Service | systemd |
| Install | one-line `setup.sh` → verified release binary → service; first-run setup and every setting (tunnel included) in the web UI |
| Gateway build targets | `arm-unknown-linux-musleabihf`, `aarch64-unknown-linux-musl` and `x86_64-unknown-linux-musl` |

### Container runtimes

Implemented in this order, behind one runtime abstraction:

1. **Colima** on every machine, Macs and N100s — `docker --context colima …` (backend
   `DockerCompatible`). The only runtime in the MVP.
2. **Apple container** on the Macs — `container …`, macOS 26 or later (backend
   `AppleContainer`).
3. **Kiri** ([libracoder/kiri](https://github.com/libracoder/kiri)) on the Macs and the
   N100s — `docker --context kiri …` (backend `DockerCompatible`).

### Dependencies

The Linux gateway uses iproute2 for interface addresses. The service permits
AF_NETLINK for this read-only query. Both were approved for the host dashboard.

The user approved this list on 2026-12-16 (record `2026-12-16.m0-scaffolding`), and
the additions marked M3 on 2026-12-17 (record `2026-12-17.m3-terminal-tmux`). Anything
not listed still needs asking.

- Rust runtime: tokio, axum, russh, rusqlite (`bundled`), serde, serde_json, tracing,
  tracing-subscriber, hmac, sha1 and sha2 (TOTP, cookie signing), getrandom, qrcode
  (TOTP enrollment QR, rendered as SVG on the server), rustls, tokio-rustls and rcgen
  (HTTPS on the LAN listener), reqwest with rustls and no default features (HTTPS
  requests to intergate, GitHub, GitLab, Gitea and Forgejo), sigstore-verify (offline public release
  attestations, with aws-lc-rs for verification only), webauthn-rs (optional
  host terminal verification, approved 2026-12-20), passgate with
  `sqlite` (passkey sign-in over the tunnel, M15, approved 2026-12-24).
- Rust build (`build.rs`): sha2, brotli, flate2.
- Rust, optional: ts-rs (TypeScript types generated from the API types).
- Rust, tests only: tokio-tungstenite (WebSocket client; M3, the version axum's `ws`
  feature already uses).
- npm: vite, typescript, jq79, @xterm/xterm (tests only), @novnc/novnc (M11), vitest.
- Tools that are not linked into the binary: cargo-zigbuild with zig (cross-compiling),
  shellcheck.

## Layout

```
Cargo.toml                  # workspace; release profile tuned for size
Makefile                    # install, test, up, build, tools, dist (the commands below)
scripts/bump-version.sh     # sets the version in Cargo.toml and Cargo.lock (releases)
scripts/test-releases.sh    # two debug builds of different versions, as releases (make test-setup)
scripts/test-setup.sh       # setup.sh for real, as root under systemd (make test-setup)
crates/lan-c0d3r/          # library + the `lan-c0d3r` binary
  build.rs                  # embeds ui/dist: ETags and precompressed variants
  src/access.rs             # SSH access: enrollment, pinning, detection, rotation, sleep
  src/agents.rs             # agent profiles: validation, storage, built-ins, launch commands
  src/auth.rs               # access control: setup token, devices, cookies, codes (2-5)
  src/cli.rs                # command-line arguments
  src/db.rs                 # SQLite: one file, migrations, blocking-pool calls
  src/detect.rs             # capability detection: a fixed read-only script, its parser
  src/keys.rs               # key pairs per machine, authorized_keys lines, host keys
  src/lan.rs                # the LAN listener's address, names and setup links
  src/machines.rs           # machine registry: validation and storage
  src/net.rs                # MAC addresses, routes, neighbors, names, local addresses
  src/power.rs              # powering on: Wake-on-LAN magic packets
  src/probe.rs              # reachability: SSH port probe, status board
  src/remote.rs             # remote commands: quoting, fixed scripts (invariant 11)
  src/service.rs            # as systemd's service: READY=1, the data directory's owner
  src/ssh.rs                # SSH client: host key pinning, commands, scripts, PTYs
  src/tls.rs                # the LAN certificate, TLS 1.3 listener (invariant 1)
  src/tmux.rs               # tmux sessions: strict names, exact-match commands
  src/totp.rs               # RFC 6238 codes, replay window, lockout, QR code
  src/tunnel/mod.rs         # the tunnel: SSH forward, channels served, backoff, self-check
  src/tunnel/settings.rs    # tunnel settings and key pairs: validation, storage
  src/tunnel/https.rs       # outgoing HTTPS: /client.json, the self-check request
  src/tunnel/passkeys.rs    # passkey sign-in with passgate (M15): the one user, pending sign-ins
  src/tunnel/visitors.rs    # what strangers can hold of the gateway: connections, requests, buffers
  src/tunnel/wire.rs        # the connection under russh: writing never waits for the server to read
  src/web/                  # HTTP server: API, embedded UI, caching
  src/web/auth.rs           # /api/auth, /api/devices, /api/totp; device check on the API
  src/web/guard.rs          # Host and Origin checks on every request
  src/web/profiles.rs       # /api/profiles
  src/web/screen.rs         # WebSocket <-> SSH direct-tcpip bridge (noVNC remote screen)
  src/web/sessions.rs       # /api/machines/{id}/sessions
  src/web/terminal.rs       # WebSocket <-> SSH PTY bridge (browser terminals)
  src/web/events.rs         # bounded, read-only dashboard observations over WebSocket
  src/web/tunnel.rs         # /api/tunnel: set-up, state, TOTP over it, key rotation
  src/web/tunnel_passkeys.rs # passkeys that sign in over the tunnel: routes
  tests/                    # end-to-end tests over TCP (signed in as a device)
  tests/access.rs           # setup, sign-in, devices, lockout, a new secret
  tests/cli.rs, tests/tls.rs # the binary itself (and as systemd starts it), the LAN listener over real TLS
  tests/common/sshd.rs      # a test SSH server: real authorized_keys, sh, PTYs, tmux
  tests/common/gate.rs      # a fake intergate: SSH forwards, /client.json, HTTPS front
  tests/tunnel.rs           # the tunnel end to end, against the fake intergate
ui/                         # Vite + TypeScript + jq79
  src/                      # components (.html) and TypeScript
  src/terminal.ts           # terminal protocol and reconnecting (no DOM)
  src/screen.ts             # a terminal on the page: connection, keys, mouse, size
  src/term/                 # its emulator (no DOM), drawing, text input, scrolling
  public/                   # copied as is (favicon); served with no-cache
docs/machine-setup.md       # preparing the Macs and N100s (WoL, SSH set-up, users)
.github/workflows/build.yml # make test and the release archives: main, pull requests
.github/workflows/release.yml # by hand: version, build.yml, then the GitHub release
setup.sh                    # the one-line installer, POSIX sh: the service, updates, uninstall
```

## Commands

All of them must pass before a task is done. The Makefile runs them, and so does CI
(`.github/workflows/build.yml`):

```sh
make install                 # npm --prefix ui ci; cargo fetch --locked
make test                    # the checks below, with the UI built first
make build                   # the release binaries (cross tools: make tools, once)
make test-setup              # setup.sh as root under systemd (CI; see below)
```

`make test` is, in order (`build.rs` embeds `ui/dist`, so the UI comes first):

```sh
npm --prefix ui run build
npm --prefix ui test
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
LAN_C0D3R_REQUIRE_UI=1 cargo test --workspace --locked
shellcheck setup.sh scripts/*.sh
```

and `make build` runs `cargo zigbuild --release --locked --target <target>` for
`arm-unknown-linux-musleabihf`, `aarch64-unknown-linux-musl` and `x86_64-unknown-linux-musl`. `make build
TARGETS=aarch64-unknown-linux-musl` builds one. `make dist` packs each into
`target/dist/lan-c0d3r-linux-<arm32|arm64|amd64>.tar.gz`, the release's file names.

- Without a UI build, `build.rs` embeds a placeholder page and warns, so Rust-only
  work still builds. With `LAN_C0D3R_REQUIRE_UI=1` (set in CI and for releases) it
  fails instead. `LAN_C0D3R_UI_DIST` points it at another build directory.
- The session and terminal tests run the real tmux, and on Linux util-linux `script`
  for PTYs; without tmux they skip themselves (CI installs it).
- Tests never start a real agent: agent sessions in tests run `/bin/sh` profiles, and a
  built-in profile is only started where detection did not find its program.
- `make test-setup` installs, updates, rolls back and uninstalls the real service, with
  two debug builds of different versions as releases (`LAN_C0D3R_DOWNLOAD_URL=file://…`).
  It needs root (it uses sudo) and systemd, and refuses to run where lan-c0d3r is
  installed. CI runs it on GitHub's runner. Elsewhere, run it only on a machine you can
  throw away: it creates and deletes the user `lan-c0d3r`, the unit and
  `/var/lib/lan-c0d3r`.
- Cross-compiling tools, once per machine (`make tools`): `rustup target add` for each
  target, `cargo install cargo-zigbuild --locked`, and zig (`pip install ziglang`) if
  there is none.
- Run it for development: `make up`. It starts the server on `https://127.0.0.1:8443`,
  with its database in `.tmp/dev-data`, and Vite on `http://localhost:5173`, which
  proxies `/api` to it and reloads the UI on each change. Until TOTP is set up, it
  makes a new setup link on each run and Vite opens it in the browser
  (`http://localhost:5173/#/setup/<token>`): no need to run `setup-url` by hand.
  `BROWSER=none make up` only prints it. Ctrl-C stops both.
- By hand: `cargo run -- setup-url --data-dir .tmp/data --listen 127.0.0.1:8443`, then
  `cargo run -- serve` with the same flags. Without `--data-dir` the database goes to
  `~/.local/share/lan-c0d3r`, or, where the service is installed, to its
  `/var/lib/lan-c0d3r` (which only its user may open). `LAN_C0D3R_LOG=debug` logs
  every request.
- The device cookie is `Secure`: Chromium keeps it on `http://localhost` (checked); a
  browser that drops it there cannot stay signed in, so open the server itself with it.
- Requests other than `GET` and `HEAD` need the page's own `Origin`: with curl, add
  `-H 'Origin: https://127.0.0.1:8443'`. API requests also need a device cookie: sign in
  in a browser, or use the tests' helpers.

Never compile on the Raspberry Pi Zero 2 W (512 MB of RAM): cross-compile and copy the
binary.

## Boundaries

- **Agentless.** Never install a lan-c0d3r daemon on target machines. lan-c0d3r runs
  commands there only over SSH, as a result of a user action or of the documented status
  probe.
- **Do not change target-machine system settings** (sudoers, firewall, power and
  Wake-on-LAN settings, container runtime installation). Detect them, and document what
  the user has to do. On target machines, lan-c0d3r writes only:
  - `~/.ssh/authorized_keys`, and only its own lines (to rotate or remove its key),
    found by their exact comment (the user adds the first line by hand);
  - reviewed setup scripts under `~/.local/share/lan-c0d3r/` (mode `0600`, refusing
    symlinks) when the user explicitly clicks to copy one to the host, leaving execution
    with `sudo` to the user;
  - the user systemd unit `~/.config/systemd/user/wayvnc.service` (mode `0600`, refusing
    symlinks, no `sudo`) when the user explicitly clicks to enable `wayvnc` on Wayland;
  - existing UTF-8 files up to 256 KiB inside the active tmux pane's working
    directory, only on explicit save through the session editor. Use the verified
    SSH connection and SFTP, refuse symlinks, compare the directory and content
    revision, and never create user files. Atomic replacement uses an exclusive
    temporary sibling and the OpenSSH POSIX rename extension. Machine browsing is read-only
    (approved 2026-12-20, record `2026-12-20.remote-files`);
  - `%LOCALAPPDATA%\lan-c0d3r\bin\lan-c0d3r-session.exe` and its exclusive temporary sibling,
    only on explicit Windows helper installation, with signature and digest verification;
  - the default session folder `~/c0d3r` on demand when starting a session in it if it
    does not exist yet;
  - binary files explicitly dropped or selected by the user in a registered machine's
    session, at most 32 MiB per file. Write only to a freshly created, private
    `lan-c0d3r-drop-<random>` directory in the target OS's temporary area over pinned
    SSH/SFTP; use exclusive creation (POSIX modes 0700/0600, Windows private ACL),
    no overwrite, arbitrary destination, or execution. Return the resulting target path
    only after the complete write. The isolated local gateway broker is unchanged
    (approved 2026-12-23, record `2026-12-23.session-file-drops`).
- **Installing tools: tmux, the optional Windows session helper, and the official GitHub/Forgejo CI runner containers.** When the user asks
  for it ("Install tmux with Homebrew" on the machine's card), lan-c0d3r runs
  `brew install tmux` as the machine's SSH user, with the `brew` detection found
  (`/opt/homebrew`, or `/home/linuxbrew/.linuxbrew` on Linux). Never with sudo, and it
  never installs Homebrew itself: without Homebrew, the UI shows the command to run by
  hand. Anything else to install needs asking first (user's decision, 2026-12-18,
  record `2026-12-18.install-tmux`). On Windows, an explicit Install session helper
  request downloads the gateway version's architecture-specific EXE and authenticates
  the Sigstore manifest and digest before transmitting it via a pinned SSH connection.
  The script verifies again, atomically writes only the managed file in local app data,
  and neither changes PATH nor creates a service. On explicit CI enable, the
  official GitHub/Forgejo runner container may be pulled; native templates, the official GitLab/Gitea/Forgejo Runner binaries and Docker
  itself must be prepared by the user. Nothing else is installed.
- **Agent credentials stay on their machine**, in per-account container volumes (or the
  host's own configuration in host mode). The gateway never stores or relays them.
- **No external resources at runtime.** The UI is served only from the embedded build:
  no CDNs, remote fonts or third-party scripts.
- **No browser system dialogs.** Never call `window.alert`, `window.confirm` or
  `window.prompt` in the UI; use native `<dialog>` modals (`confirmDialog` in
  `ui/src/dialog.ts`).
- **Never use runtime features that publish ports to the internet** (such as
  `kiri share`): they would bypass every access control below.
- Ask before adding dependencies, changing a security invariant, or changing the
  installer's download URLs.

## Security invariants

lan-c0d3r has no user accounts: whoever gets past its access control controls every
registered machine. These invariants keep that safe. Every change must keep them, and
each one needs tests.

1. **Listeners.**
   - *LAN*: always on (port configurable), HTTPS only, and TOTP is always required on
     it. Its certificate is self-signed (ECDSA), made at install, and its fingerprint
     is printed with the setup link. It is also the way back in when the tunnel fails.
   - *Tunnel*: optional, set up from the web UI. The tunnel's SSH channels are served
     directly, without a local socket, so the server knows that a request came through
     the tunnel without trusting any header. Who gets in through it is one of three
     modes (approved 2026-12-24, M15): `totp` (default), where a code signs in, or a
     passkey registered on the tunnel's own address; `passkey`, where only such a
     passkey does; and `off`, for a tunnel server that protects it (such as intergate
     with private access). `passkey` can be turned on only once a passkey has signed in
     at that address, and at another address it counts as `totp`, never as `off`.
2. **First-run setup.** Until TOTP is enrolled, the server serves nothing but the setup
   page, and only to the browser that opens the single-use setup link printed by the
   installer. `lan-c0d3r setup-url` prints a new link and invalidates the previous
   one. The page shows the secret as a QR code and an `otpauth://` URI, and enrollment
   completes only after a valid code is entered.
3. **TOTP.**
   - RFC 6238: SHA-1, 6 digits, 30-second steps, one step of tolerance either way.
     Codes are compared in constant time.
   - A time step that was accepted once is never accepted again (no replay).
   - Failed attempts are limited **globally**, not per address: behind a tunnel every
     request comes from `127.0.0.1`, and `X-Forwarded-For` can be forged. After 5
     failures, the lockout doubles with each further failure, up to 1 hour. Failures
     and lockouts are logged.
   - In `passkey` mode the tunnel refuses codes to sign in before looking at them, so
     strangers cannot cause a lockout, and it does not accept TOTP device cookies.
   - The secret is generated on the gateway and stored with mode `0600`.
   - Recovery: `lan-c0d3r totp reset` on the gateway removes the secret, every device
     and the tunnel's passkeys, and goes back to first-run setup.
   - The gateway has no real-time clock: the login page shows the server's time, so a
     clock that NTP has not set yet is easy to spot.
4. **A fresh code for sensitive changes.** Tunnel settings, changing who gets in
   through the tunnel, resetting TOTP, revoking devices, and registering or removing a tunnel
   passkey need a code entered at that moment, not only a valid device cookie.
5. **Device cookie.** A valid code sets a signed, `HttpOnly`, `Secure`,
   `SameSite=Strict` cookie that names a device record. Devices are listed in the UI and
   can be revoked; revoking one takes effect on the next request, WebSockets included.
   Wherever TOTP applies, every API request and WebSocket upgrade needs a valid device;
   static assets and the login endpoint do not.
   - *Tunnel passkeys* (passgate) work only at the tunnel's exact origin, require user
     verification, and answer each challenge once, from the browser that asked for it.
     Their session's cookie has the same attributes and is accepted only through the
     tunnel. It names a device record: neither is worth anything without the other.
     It ends after 24 hours without a request once it is bound to the device with DBSC;
     otherwise after 10 minutes, or the 1, 12 or 24 hours the user chose with a fresh
     code (approved 2026-12-25). After 7 days in any case. Removing a passkey ends its
     sessions; in `passkey` mode the last one that has worked cannot be removed. Turning
     that mode on ends the sessions made over the tunnel with a code. Failures do not count toward the TOTP lockout, and pending sign-ins are
     capped by dropping the oldest, so strangers can neither lock nor exhaust anything.
6. **Tunnel self-check.** Unless the mode is `totp`, the gateway requests its own public
   URL without cookies at startup and periodically. If the request reaches lan-c0d3r
   (`off`), or gets past the sign-in (`passkey`), the tunnel is unprotected: the UI shows a persistent warning and the log
   records it. It warns; it does not block.
7. **Origin check.** Every request other than `GET` or `HEAD`, and every WebSocket
   upgrade, is rejected unless `Origin` exactly matches a configured origin. Other
   subdomains of the same tunnel server are same-site, so `SameSite` cookies alone do
   not stop their pages.
8. **Host check.** Requests whose `Host` is not a configured name are rejected (DNS
   rebinding).
9. **Content Security Policy.** HTML is served with `script-src 'self'` (no
   `'unsafe-eval'` and no `'unsafe-inline'`: jq79 runs with `safeEval`),
   `frame-ancestors 'none'` and `X-Content-Type-Options: nosniff`. `style-src` is
   `'self' 'unsafe-inline'`: components and libraries use `<style>` elements and
   `style` attributes (settled in M3, then for xterm.js, record `2026-12-17.m3-terminal-tmux`). Templates escape
   everything they render, so inline styles do not open a way in by themselves.
10. **SSH keys and host keys.**
    - If a host passkey is configured, verify a fresh assertion on that direct
      host shell socket before opening the local broker or legacy SSH. Require the exact registered
      origin and user verification. Refuse malformed records. Registration
      and removal require a signed-in device and fresh TOTP. Removal also
      requires the registered passkey. Do not log challenges or credentials.
    - One ed25519 key pair per machine and one per tunnel, generated on the gateway,
      stored with mode `0600`. Private keys never leave the gateway; the UI shows only
      public keys.
    - The `authorized_keys` line offered for a machine is
      `from="<gateway address>",restrict,pty,port-forwarding,permitopen="127.0.0.1:5900" <public key> lan-c0d3r:<gateway id>:<machine id>`:
      usable only from the gateway, with no agent or X11 forwarding, and port forwarding
      restricted strictly to `127.0.0.1:5900` (the machine's local VNC server; updated in
      M11 with user approval, record `2026-12-18.m11-vnc`).
    - Rotation adds the new key's line using the current key, checks that the new key
      works, and only then removes the old line, over the new key's connection. Until
      the new key works, the old one stays. Removing a machine offers to remove its line.
    - Each machine's host key is pinned during its SSH set-up, after the user confirms
      its fingerprint; until then lan-c0d3r does not connect to it.
    - The tunnel server's host key comes from intergate's `/client.json`, fetched over
      HTTPS with a verified certificate; for other sish servers the user confirms its
      fingerprint.
    - A host key that does not match refuses the connection until the user pins it
      again.
    - User-approved automatic SSH enrollment is the only password exception
      (2026-12-23): a signed-in device, fresh TOTP, exact registered account,
      pinned host fingerprint and explicit request are required. The password
      travels once over trusted HTTPS and pinned SSH authentication, never
      in a command, response, log, persistent storage or automatic retry.
      The one bounded operation only appends the restricted public key to the
      user's own authorized_keys; verify a new key-only connection before
      marking ready. Keep manual setup; never elevate or change sshd.
      A tunnel terminates TLS at the proxy, so use only a trusted gateway or
      trusted tunnel. Windows enrollment supports standard accounts only.
    - The local gateway PTY is started only via a root-owned Unix socket restricted
      to the gateway service group; its separate dynamic user cannot read the
      web service state, use its update socket, or elevate privileges. Closing
      its connection ends the shell and its service cgroup.
11. **Remote commands.** Values that come from users (names, paths, images) are checked
   against strict patterns and quoted for the remote shell (including Fish). Fixed Unix
   scripts run through /bin/sh, not the detected interactive login shell. They are never
   pasted into a command string unchecked.
12. **Containers.**
    - Never mount a container runtime's socket.
    - Run as a non-root user, with `--cap-drop=ALL` (adding back only what is
      documented) and `--security-opt no-new-privileges`.
    - Set memory, CPU and PID limits on every container.
    - A container mounts only its own account volume and workspace.
13. **No secrets in logs**: no TOTP secrets or codes, cookies, keys, target passwords or agent tokens.

## Git workflow

- Commit messages in English, in the imperative, as Conventional Commits (`feat:`,
  `fix:`, `docs:`, `chore:`, `test:`).
- Small, focused commits, one task each.
- Never commit `ui/dist/`, `target/` or anything in `.tmp/`.
- Releases are built only by GitHub Actions: an archive per Linux target, x64/ARM64 Windows session helper EXEs, `setup.sh`,
  `VERSION`, `SHA256SUMS` and a Sigstore build provenance bundle. Never publish binaries built by
  hand.
- To release: Actions → Release → Run workflow, from `main`, choosing `patch`, `minor`
  or `major` (and whether it is a pre-release). It runs `build.yml` at that commit as
  the new version, and only if that passes commits `chore: release vX.Y.Z`, tags
  `vX.Y.Z`, pushes both to `main` and publishes the release. Then it publishes that
  release's `setup.sh` on GitHub Pages (`https://jgermade.github.io/lan-c0d3r/setup.sh`),
  which needs Pages on, with "GitHub Actions" as its source (Settings → Pages, once).
  The version lives only in `crates/lan-c0d3r/Cargo.toml` (and `Cargo.lock`).
