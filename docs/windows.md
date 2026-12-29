# Native Windows targets (experimental)

For installing Microsoft OpenSSH Server, registering the PC, setting up its SSH
key, verifying the host fingerprint and opening direct sessions, see the
[Windows 11 setup in the machine guide](machine-setup.md#windows-11-experimental).
The gateway runs on Linux. Windows targets need no WSL or tmux for direct sessions.

## Optional persistence

For normal Windows 11 x64 or ARM64 targets, select **Install session helper**
under **Persistent sessions** on the machine's card. The gateway downloads the
EXE matching its own release, verifies the version-bound Sigstore manifest and
SHA-256, then sends it through the already pinned SSH connection. The target
verifies the checksum again and installs it at
`%LOCALAPPDATA%\lan-c0d3r\bin\lan-c0d3r-session.exe`, as the SSH user. No
administrator rights, services, scheduled tasks or PATH changes are needed.
The gateway automatically detects this managed location. If an older helper
was manually installed, **Install current helper** leaves it untouched and
installs the release-matched helper in the managed location.

A manual alternative is to download the matching
`lan-c0d3r-session-windows-amd64.exe` or `lan-c0d3r-session-windows-arm64.exe`
from a trusted release and verify its signed manifest and checksum; rename
it to `lan-c0d3r-session.exe` and place it in a trusted directory on the SSH
user's PATH. Developers can still build with stable Rust and MSVC:
`cargo build --locked --manifest-path windows-session/Cargo.toml`.

From a non-elevated Windows terminal as that same user, run one of these
commands in the desired working folder and leave the process running.

```powershell
$helper = "$env:LOCALAPPDATA\lan-c0d3r\bin\lan-c0d3r-session.exe"
& $helper serve shell
# or: & $helper serve agy
# or: & $helper serve claude
# or: & $helper serve codex
# or: & $helper serve opencode
# or: & $helper serve copilot
```

With a manually installed helper on PATH, use `lan-c0d3r-session.exe` directly
instead of `& $helper`.

OpenCode and Copilot persistence require a helper that supports that runner. Select
**Install current helper** if using an older release, or update your manual
installation. The original runners remain usable with older helpers.

Choose **Attach persistent** on the matching card. The button signifies
helper discovery, not a running console. Each runner has one console and
accepts one client at a time. Closing the browser disconnects the client.
The next attachment receives up to 128 KiB of raw console history held in
memory. A first screen may be incomplete after heavy output. Exit the shell
or CLI to stop the console. Logging out of Windows or restarting the PC
can end the process. Do not use an elevated account. To remove the managed helper,
exit its running consoles and delete its EXE in the user-local bin directory.
It does not register services or modify PATH.

The gateway runs the helper's attach mode over an authenticated SSH exec
channel without a PTY. The local pipe rejects network clients, grants the
user SID access and verifies the owner on connect. Input is a little-endian
u32 byte count followed by that many bytes (up to 1 MiB). Zero introduces
a pair of little-endian u16 dimensions. Output is the raw ConPTY stream.
