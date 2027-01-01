# lan-c0d3r

Manage the coding-agent machines of your LAN from one small gateway.

A single Rust binary on a Raspberry Pi Zero 2 W serves a web UI to register machines
(Mac mini, Linux mini PCs), wake them with Wake-on-LAN, and run Claude Code, Antigravity CLI,
Codex CLI, [OpenCode](docs/opencode.md) and [GitHub Copilot CLI](docs/copilot.md) sessions in tmux, from the LAN or from anywhere
through a sish-compatible tunnel such as [intergate](https://github.com/jgermade/intergate).

Experimental [native Windows targets](docs/windows.md) support direct PowerShell, CLI launchers and an optional ConPTY helper, installable from the machine card as a signed release executable.

**Status:** early development: milestone M6 (the one-line installer below, and
releases built by GitHub Actions), on top of M5 (access control: HTTPS on the LAN, an
authenticator app's codes set up from a single-use link, signed-in devices that can be
signed out, and the tunnel to intergate or another sish server, set up from the web UI,
with codes over it unless the tunnel server keeps strangers out), M4 (agent profiles:
Claude Code and Antigravity CLI sessions with Remote Control, plus Codex CLI sessions,
usable from the browser terminal too, keeping the machine awake while they run), M3 (tmux
sessions in a browser
terminal that survives closing the page), M2 (SSH access with a key per machine and
pinned host keys, capability detection, sleep) and M1 (machine registry, Wake-on-LAN,
status checks). Each is tested in a sandbox; tests on the real hardware are pending.

lan-c0d3r runs no daemon on the machines it manages and installs nothing on them but
tmux with the machine's own Homebrew, or the signed optional Windows session helper,
when you ask. Everything else it needs there is listed, with the commands to run, in [`docs/machine-setup.md`](docs/machine-setup.md).

## Authenticator icon

New TOTP enrollment and replacement QR codes include the optional `image`
parameter pointing to the public [lan-c0d3r logo](https://jgermade.github.io/lan-c0d3r/logo.png).
Authenticators that support this extension (such as FreeOTP) can display it;
Authy chooses a logo based on the issuer and allows manual customization.
The image is identical for every gateway and contains no credentials.
There is no change to the issuer, secret, code algorithm or existing enrollments.
The gateway and its web UI do not fetch the image; an authenticator may
optionally retrieve it over HTTPS.

## Share files with a session

Drop files anywhere on a connected tmux shell or agent session, or choose
them with the button in the upload panel of its header. Text dropped on a
session is pasted into the terminal without pressing Enter. The panel also
lists the last files uploaded to that session from this browser (names, sizes
and remote paths, kept in the browser's local storage until you clear them). Native Windows sessions can use
the same control. lan-c0d3r uploads the bytes over the machine's verified SSH
connection to a new private directory in that machine's OS temporary area;
it never writes to the panel's current workspace or overwrites an existing
file. Copy the full remote path or insert it as a quoted string into the
terminal without submitting it. The path is not a gateway download link.
Files are limited to 32 MiB each (up to eight files and 64 MiB per selection),
with one upload at a time on the gateway. Temporary files follow the target's
ordinary temp-directory cleanup policy; make a permanent copy yourself if
needed. The separate passkey-gated local gateway shell does not support this
feature yet.

## Type from a phone

Swipe vertically to read history or sideways to see more columns. To type,
tap the row with the visible cursor. If the program hides the cursor or you
are reading history, use the keyboard button.

While a phone's or tablet's on-screen keyboard is open for a terminal, a row
above it offers Esc, Tab, arrows and common Ctrl combinations; swipe it for
more. **Ctrl** holds for the next key, from the row or the keyboard. The page
shrinks to the space left, so the prompt stays in sight.

## Local gateway terminal

Select **Terminal** from **Host overview**. The Linux gateway needs no SSH
server or machine registration for this shell. The installer provisions a
private systemd socket: the web service forwards terminal bytes to a separate
unprivileged `lan-c0d3r-host` user with its own home, no sudo and no access to
the gateway's keys or database. Closing the terminal ends the shell.
If updating from an older release through the UI, run the signed release's
installer with `sh -s -- reinstall` once to provision the new systemd units.
The local shell uses the existing optional passkey check.

## Connection recovery

The dashboard uses an authenticated, read-only WebSocket (`/api/events`) to
receive machine, SSH, runner and session observations. One gateway-side producer
shares the status board and bounded session queries across viewing tabs. A
complete snapshot every three seconds is also the heartbeat; an unavailable
session list is distinct from an empty one. The browser falls back to HTTP
polling if the event stream is unavailable. The HTTP API is monitored
separately, and commands and configuration changes still use HTTP only. If
HTTP fails while authorized events remain live, verified status stays visible
but HTTP actions are disabled. If both channels fail, cached data becomes
unverified. Terminal and screen sockets are independent.

Device revocation closes the events stream. Tunnel event sockets have a
30-second maximum lease and must perform a fresh proxy-authorized upgrade;
an explicit HTTP access rejection immediately closes the browser's event
stream until HTTP authorization is restored. This bounds proxy authorization
rechecks rather than reusing an existing socket as indefinite access.

A gateway outage leaves the last known machine and session data visible but
unverified. The application probes for recovery with bounded read deadlines,
then refreshed reads re-verify the machine status without reloading the tab.
A protected Intergate tunnel with the opt-in renewal endpoint can renew
its short access cookie using the browser's authenticated dashboard session;
only safe reads are retried and no TOTP or write is replayed. Install compatible
versions of both applications. If dashboard authentication has expired or
the proxy is older, select Reconnect in the notification to reload the
current browser tab and restore access through the proxy's normal sign-in
flow. Reloading starts from the current URL, including its route; it discards
unsaved page state. Automatic recovery does not reload the page.

## Host terminal passkey

Open **Settings → Security** from a signed-in device on the stable HTTPS
address you use for the gateway. A fixed intergate hostname works. Use a
trusted certificate and a DNS name. Enter a fresh TOTP code, then follow the
browser prompt. New passkeys are named `c0d3r:<gateway hostname>` (for example
`c0d3r:pi-zero`), or `c0d3r:lan-c0d3r` if no valid hostname is available.
No email is required. Previously registered passkeys remain valid with their
original labels. The gateway stores the public credential and origin.

Registration is optional. Once enabled, each new direct host terminal
requires user verification on the registered origin (same scheme, host
and port). For the local gateway shell there is no SSH key or host pin. Legacy
loopback SSH terminals still require both. Other features,
including ordinary tmux sessions, are outside this check.

Keep a backup with your passkey provider. Only one passkey is supported.
Settings → Security lists the registered origin, optional provider label, browser-reported
registration OS, authenticator attachment and transports (when supplied), and registration
date. These are display hints, not verified provider identity; the browser cannot reliably
identify which password manager saved the passkey. Previously registered passkeys remain
valid; enrollment details that were not recorded are shown as unknown.
Before changing the gateway URL, remove the passkey on its original origin
using both the passkey and a fresh TOTP code. Resetting TOTP does not
remove it.

## Machine resource usage

Opening an online machine with verified SSH samples CPU, GPU, memory and
system disk use. The browser requests a new sample ten seconds after the
previous one while the page is visible. The disk gauge shows space used on
`/` or the Windows system drive. An unavailable counter shows a dash.
GPU readings depend on the driver. Linux uses the busiest available DRM or
NVIDIA device, macOS reads the accelerator counter and Windows reports the
highest available GPU engine counter. No agent or elevated access is needed.

## Scrolling a tmux session

Scroll up with the wheel, a finger or **Shift+PageUp** to read the session's
history. It opens over the terminal at the same place and moves freely, and
new output does not move it. Only the part you scroll to is read from the
machine. Typing, scrolling down to the end or **Go to the end** returns to the
live screen. Select text in it as on any page.

New sessions keep 10,000 lines, or more if your tmux is set to. Sessions made
by v0.0.28 or earlier keep 2,000 unless your tmux says otherwise. Programs that
use the full screen, such as `vim` and `less`, leave no history: they receive
the scroll themselves.

New Claude Code launches in tmux default to the classic renderer so the browser
can scroll through tmux history. While reading, each shaded `❯` prompt stays
at the top until the next one reaches it. Only prompts in the loaded rows of
a Claude session can stick. To switch a running Claude session, enter
`/tui classic` if your version supports it. To keep Claude's fullscreen mode,
set `CLAUDE_CODE_NO_FLICKER=1` in the profile for new launches.

The built-in Codex profile starts new and resumed conversations with
`--no-alt-screen` so tmux can keep the output. Custom arguments and running
processes are left alone. In loaded history, the bold, dim `›` of a submitted
message stays above its answer. The editable input stays in place.

Antigravity uses a coloured `>` for input. Only matching lines above the
live screen can stick, so a draft remains editable.

Direct shells that send OSC 133 prompt and command execution marks can also
pin command lines while reading history. tmux captures omit these marks.

## Remote files

Choose **Files** on an online machine with verified SSH to browse its home
directory in read-only mode. In a tmux session, choose `</>` to open the
active pane's working directory in the bundled Monaco editor. The target needs
the SFTP subsystem enabled. Nothing is installed there.

Expand folders in place and switch between tabs without losing edits.
Open existing UTF-8 text files up to 256 KiB. Use **Save** or **Ctrl/Cmd+S**
to write changes. The editor checks the folder and file revision first. If
another client changed the file, copy your edits before reopening it. Saving requires directory write access and OpenSSH POSIX rename.
The editor stages a temporary sibling and atomically replaces the file.
Mode bits are preserved. Replacement breaks hard links and can lose extended
attributes or ACLs. An interrupted transfer may leave a hidden temporary file.
Links, special files, common credential paths and folders with over 2,000
visible entries are excluded.

## Install

On the gateway (Linux with systemd on ARM32 hard-float, ARM64 or x86-64):

```bash
curl -fsSL https://jgermade.github.io/lan-c0d3r/setup.sh | sh
```

It installs the latest release as a systemd service and prints the link to the
first-run setup, which happens in the browser. `sh -s -- update` and
`sh -s -- uninstall` do what they say; `sh -s -- --help` lists the rest. Details, and
preparing the machines it manages, in [`docs/machine-setup.md`](docs/machine-setup.md).

## Gateway updates

Open **Settings → Updates** or click the version in the header. Check GitHub manually
or opt into checks every six hours. Pre-releases are optional. A dot by the version
indicates a newer release. A check sends the gateway version and IP address to
GitHub. It never installs anything.

To enable in-app updates on an existing gateway, run the first Sigstore-enabled
release's installer once.

```sh
curl -fsSL https://jgermade.github.io/lan-c0d3r/setup.sh | sh -s -- reinstall
```

This initial installer is the trust bootstrap. Use a trusted copy. It needs systemd,
curl, sha256sum, runuser and timeout.
The web service stays unprivileged. A signed-in device and a fresh authenticator
code are required to start installation from the browser. The independent systemd
helper accepts a newer version number through a local socket. It downloads only
from this repository, verifies the version-bound signature on SHA256SUMS and
checks the matching Linux archive before unpacking it.

Direct connections close during restart. Remote tmux sessions survive. The page
reconnects and reloads after success. If startup fails, the helper restores the
previous binary and SQLite files from the root-only backup in
`/var/lib/lan-c0d3r-update`. Check `sudo journalctl -u 'lan-c0d3r-update@*'`
if the gateway stays offline. A power loss during replacement can require manual
recovery. Installer or unit changes still require running setup.sh.

### Release verification

GitHub Actions uses its short-lived OIDC identity to attest the Linux archives,
installer and SHA256SUMS with Sigstore. The manifest includes the digest of
`VERSION` (the numeric version followed by a newline). The workflow verifies
the published bundle format before pushing a tag. It needs no signing secret.

The installed Rust binary checks the bundle offline against embedded public
Sigstore roots, the transparency log proof and the exact release workflow on
`main`. It also checks the repository and owner IDs and requires a GitHub-hosted
runner. Neither GitHub CLI nor a GitHub token is needed on the gateway.
Keep the verifier dependency up to date for root rotations. If a gateway cannot
trust a new signing root, use a freshly trusted installer to bootstrap it again.

To check a downloaded release with a trusted, Sigstore-enabled binary, place
`SHA256SUMS`, `SHA256SUMS.sigstore.json` and your archive in one directory.
For example, for version 1.2.3 on ARM64, run the following there.

```sh
lan-c0d3r verify-release 1.2.3 &&
  sha256sum --check --ignore-missing SHA256SUMS
```

Check that the output explicitly includes your archive with a successful result.
The initial installer and its first binary remain a separate trust decision.
The installer checks downloaded files against checksums obtained over HTTPS.

## Development

```bash
make install
```

```bash
make up
```

`make up` runs the server and the UI with live reload, and until lan-c0d3r is set up,
opens the setup link in the browser. `make test` runs every check, `make build` the
release binaries (`make tools` once first, for cross-compiling). Releases are made by the Release workflow in GitHub
Actions. Details in [`STACK.md`](STACK.md), Commands.

## Documents

- [`docs/opencode.md`](docs/opencode.md): OpenCode installation, detection and sessions.
- [`docs/copilot.md`](docs/copilot.md): GitHub Copilot CLI installation, sign-in and sessions.
- [`docs/ci-runners.md`](docs/ci-runners.md): optional GitHub Actions, GitLab CI, Gitea and Forgejo Actions runners on registered machines.
- [`STACK.md`](STACK.md): stack, commands, boundaries and security invariants.
- [`ROADMAP/`](ROADMAP/): the plan; the latest dated directory is the current one.
- [`RECORD/`](RECORD/): project memory (decisions, progress, findings).
- [`AGENTS.md`](AGENTS.md): rules for agents (`CLAUDE.md` symlinks to it).

All code and documentation in this repository are written in English.

## CI runners

Enable isolated GitHub Actions JIT, GitLab CI project, Gitea or Forgejo Actions repository runners per registered
machine, with native mode for dedicated accounts, explicit drain/revoke controls and a scoped token
held only in gateway memory. See [CI runner setup](docs/ci-runners.md).
