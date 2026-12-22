# Native Windows targets (experimental)

The gateway still runs on Linux. Use a standard local Windows account on Windows
11 with Microsoft OpenSSH Server, SFTP and Windows PowerShell available. Use
the stock command shell for SSH. No WSL, tmux or helper is needed for direct
sessions.

1. Add the PC's LAN address, SSH port and local username. In SSH setup select
   **Windows OpenSSH** if the banner did not select it automatically.
2. On the PC append the displayed public key line to the user's
   `%USERPROFILE%\.ssh\authorized_keys` (UTF-8 without BOM). Keep the
   restrictions and private file permissions. Do not use the shared
   administrators key file. Verify the ED25519 fingerprint locally before
   pinning. Rotation and removal of the Windows key line are manual.
3. Test the connection. **Check now** refreshes discovery. **Open direct**
   starts PowerShell or a detected CLI on the machine, in the SSH account,
   outside containers. Closing the connection ends a direct session. CLIs
   must be on the SSH user's PATH and independently configured on the PC.
4. **Files** browses the home folder read-only via SFTP. Editing a session
   directory requires verified pane paths and atomic saves, currently only
   available on tmux targets. For screen access use a compatible VNC server
   reachable on 127.0.0.1:5900. RDP is detected only.

## Optional persistence

Build on Windows with stable Rust and the MSVC build tools. From the repository
root run `cargo build --locked --manifest-path windows-session/Cargo.toml`.
Place `windows-session\target\debug\lan-c0d3r-session.exe` in a trusted
directory on the SSH user's PATH. Confirm that SSH can find it and run
**Check now**. No installer or automatic deployment is involved.

From a non-elevated Windows terminal as that same user, run one of these
commands in the desired working folder and leave the process running.

```powershell
lan-c0d3r-session.exe serve shell
lan-c0d3r-session.exe serve agy
lan-c0d3r-session.exe serve claude
lan-c0d3r-session.exe serve codex
lan-c0d3r-session.exe serve opencode
```

OpenCode persistence requires an updated helper that supports that runner. Rebuild
from the version documenting [OpenCode setup](opencode.md), replace the helper on
the target user's PATH and select **Check now**; older helpers still support the
original runners but cannot attach an OpenCode console.

Choose **Attach persistent** on the matching card. The button signifies
helper discovery, not a running console. Each runner has one console and
accepts one client at a time. Closing the browser disconnects the client.
The next attachment receives up to 128 KiB of raw console history held in
memory. A first screen may be incomplete after heavy output. Exit the shell
or CLI to stop the console. Logging out of Windows or restarting the PC
can end the process. Do not use an elevated account.

The gateway runs the helper's attach mode over an authenticated SSH exec
channel without a PTY. The local pipe rejects network clients, grants the
user SID access and verifies the owner on connect. Input is a little-endian
u32 byte count followed by that many bytes (up to 1 MiB). Zero introduces
a pair of little-endian u16 dimensions. Output is the raw ConPTY stream.
