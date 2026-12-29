# GitHub Copilot CLI sessions

[GitHub Copilot CLI](https://docs.github.com/en/copilot/how-tos/copilot-cli) can run as
an interactive coding agent over the existing lan-c0d3r terminal.

## Prepare the target

Install the CLI yourself as the machine's dedicated, non-admin SSH user, following
[GitHub's installation instructions](https://docs.github.com/en/copilot/how-tos/copilot-cli/set-up-copilot-cli/install-copilot-cli).
The gateway never installs it. Check `copilot --version`: it must name GitHub Copilot
CLI. The unrelated AWS Copilot CLI also installs a command named `copilot`; if both are
there, put the absolute path of GitHub's in the profile's program field.

On macOS and Linux, detection looks in the user's login-shell PATH and the usual binary
directories (`~/.local/bin`, `/usr/local/bin`, Homebrew). On Windows, it checks that
PowerShell can resolve an application named `copilot`.

## macOS and Linux

1. Ensure SSH access and tmux are set up (see [machine setup](machine-setup.md)).
2. Select **Check now**; Copilot should appear among the session runners.
3. Start a Copilot session in the project folder. Its built-in profile runs `copilot`
   with no arguments, so it opens the interactive TUI. The profile can be edited and
   reset, like the other built-ins.
4. The first time, type `/login`, open the link (it is in **Links**) and enter the
   one-time code. It needs a GitHub account with access to Copilot.
5. Closing the browser detaches the tmux client. Open the same session again to
   continue. The standard keep-awake wrapper applies if the machine supports it.

lan-c0d3r has no Copilot usage integration and no Remote Control toggle for it: Copilot
CLI turns its own remote control on from inside the session, with `/remote on`, not with
a start-up flag. That shares the session through GitHub; see
[GitHub's guide](https://docs.github.com/en/copilot/how-tos/copilot-cli/use-copilot-cli/steer-remotely).

## Windows (experimental)

Follow [native Windows setup](windows.md). After **Check now**, the Copilot card offers
**Open direct** when detected; disconnecting ends that terminal.

For the optional persistent console, use **Install session helper** (or **Install
current helper**: helpers from older releases do not know Copilot). From a non-elevated
terminal on Windows, in the intended project folder, run:

```powershell
& "$env:LOCALAPPDATA\lan-c0d3r\bin\lan-c0d3r-session.exe" serve copilot
```

Then select **Check now** and **Attach persistent** on the Copilot card.

## Credentials and privacy

Copilot CLI keeps its sign-in on the target machine: in the system's keychain or, without
one (usual on a headless Linux machine), in plain text under `~/.copilot`. The file
browser never opens that directory. If you move it with `COPILOT_HOME`, keep it outside
shared workspaces. Do not place GitHub tokens in lan-c0d3r profile environment fields.
