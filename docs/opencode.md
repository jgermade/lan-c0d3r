# OpenCode sessions

[OpenCode](https://opencode.ai/) can run as an interactive coding agent over the
existing lan-c0d3r terminal. It supports a choice of model providers.

## Prepare the target

Install the CLI yourself as the machine's dedicated, non-admin SSH user, following
[OpenCode's installation instructions](https://opencode.ai/docs/). On Windows,
use a native executable accessible to that user's PowerShell session. Check
`opencode --version`. The gateway never installs OpenCode.

On macOS and Linux, detection looks in the user's login-shell PATH and the usual
binary directories, including `~/.opencode/bin`. On Windows, detection checks that
PowerShell can resolve an application named `opencode`.

## macOS and Linux

1. Ensure SSH access and tmux are set up (see [machine setup](machine-setup.md)).
2. Select **Check now**; OpenCode should appear among the session runners.
3. Start an OpenCode session in the project folder. Its built-in profile uses
   the detected executable with no arguments, so it opens the interactive TUI.
   The profile can be edited and reset, like the other built-ins.
4. Type `/connect` in OpenCode to configure the provider. Complete its sign-in
   on the target machine. Accounts and provider credentials are managed by OpenCode,
   not by the gateway. Do not place API keys in lan-c0d3r profile environment fields.
5. Closing the browser detaches the tmux client. Open the same session again to
   continue. The standard keep-awake wrapper applies if the machine supports it.

OpenCode has no lan-c0d3r usage-quota integration or Remote Control toggle; the
browser terminal is the connection. No OpenCode web server or public port is
configured by the gateway. Container workspaces are a separate future milestone.

## Windows (experimental)

Follow [native Windows setup](windows.md). After **Check now**, the OpenCode
card offers **Open direct** when detected. This opens OpenCode via PowerShell
outside containers; disconnecting ends the direct terminal connection.

For the optional persistent console, use **Install session helper** (or **Install current helper** for older helpers) as described in the Windows guide. A manual PATH installation also works.
From a non-elevated terminal on Windows, in the intended project folder, run:

```powershell
& "$env:LOCALAPPDATA\lan-c0d3r\bin\lan-c0d3r-session.exe" serve opencode
```

For a manual PATH installation, use `lan-c0d3r-session.exe serve opencode` instead.

Then select **Check now** and **Attach persistent** on the OpenCode card. The
helper keeps the console alive on Windows; it is manually started by you and
supports one attached client at a time. This does not start OpenCode's web service.

## Credentials and privacy

OpenCode's own configuration and provider storage remain on the target machine.
The file browser excludes common credentials paths, including OpenCode's
default data and state directories; keep custom account data paths outside
shared workspaces. Manage providers through OpenCode itself. See
[OpenCode provider docs](https://opencode.ai/docs/cli/providers/).
