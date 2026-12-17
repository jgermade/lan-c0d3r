# lan-coders

Manage the coding-agent machines of your LAN from one small gateway.

A single Rust binary on a Raspberry Pi Zero 2 W serves a web UI to register machines
(Mac mini, Linux mini PCs), wake them with Wake-on-LAN, and run Claude Code and
Antigravity CLI sessions in tmux, isolated in containers, from the LAN or from anywhere
through a sish-compatible tunnel such as [intergate](https://github.com/jgermade/intergate).

**Status:** early development: milestone M3 (tmux sessions in a browser terminal that
survives closing the page), on top of M2 (SSH access with a key per machine and pinned
host keys, capability detection, sleep) and M1 (machine registry, Wake-on-LAN, status
checks). To prepare the machines, see
[`docs/machine-setup.md`](docs/machine-setup.md).

- [`STACK.md`](STACK.md): stack, commands, boundaries and security invariants.
- [`ROADMAP/`](ROADMAP/): the plan; the latest dated directory is the current one.
- [`RECORD/`](RECORD/): project memory (decisions, progress, findings).
- [`AGENTS.md`](AGENTS.md): rules for agents (`CLAUDE.md` symlinks to it).

All code and documentation in this repository are written in English.
