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

On the gateway (64-bit Linux with systemd, such as Raspberry Pi OS Lite):

```bash
curl -fsSL https://jgermade.github.io/lan-c0d3r/setup.sh | sh
```

It installs the latest release as a systemd service and prints the link to the
first-run setup, which happens in the browser. No release is out yet: until one is,
the script stops and says so. `sh -s -- update` and
`sh -s -- uninstall` do what they say; `sh -s -- --help` lists the rest. Details, and
preparing the machines it manages, in [`docs/machine-setup.md`](docs/machine-setup.md).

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
