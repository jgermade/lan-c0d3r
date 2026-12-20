# lan-c0d3r

Manage the coding-agent machines of your LAN from one small gateway.

A single Rust binary on a Raspberry Pi Zero 2 W serves a web UI to register machines
(Mac mini, Linux mini PCs), wake them with Wake-on-LAN, and run Claude Code, Antigravity CLI
and Codex CLI sessions in tmux, isolated in containers, from the LAN or from anywhere
through a sish-compatible tunnel such as [intergate](https://github.com/jgermade/intergate).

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
tmux, with the machine's own Homebrew, when you ask; everything else it needs there is
listed, with the commands to run, in [`docs/machine-setup.md`](docs/machine-setup.md).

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

To enable installation on an existing gateway, run the signed release's installer
once after the maintainer has configured signing.

```sh
curl -fsSL https://jgermade.github.io/lan-c0d3r/setup.sh | sh -s -- reinstall
```

This initial installer is the trust bootstrap. Use a trusted copy. It needs systemd,
curl, sha256sum, runuser, timeout and OpenSSH with `ssh-keygen -Y verify`.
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

### Release signing for maintainers

Create a dedicated Ed25519 key once on a trusted machine, outside the checkout.
Keep a protected offline backup. Protect access to release workflows and secrets.

```sh
ssh-keygen -t ed25519 -N '' -f lan-c0d3r-release
gh secret set LAN_C0D3R_RELEASE_KEY --repo jgermade/lan-c0d3r < lan-c0d3r-release
```

The Release workflow embeds only the public key in setup.sh and publishes
`SHA256SUMS.sig`. Without the secret, releases support manual installation only.
Changing the key requires bootstrapping existing gateways again.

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

- [`STACK.md`](STACK.md): stack, commands, boundaries and security invariants.
- [`ROADMAP/`](ROADMAP/): the plan; the latest dated directory is the current one.
- [`RECORD/`](RECORD/): project memory (decisions, progress, findings).
- [`AGENTS.md`](AGENTS.md): rules for agents (`CLAUDE.md` symlinks to it).

All code and documentation in this repository are written in English.
