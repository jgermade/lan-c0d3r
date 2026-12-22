# CI runners on your LAN

lan-c0d3r can enable GitHub Actions self-hosted runners on registered, SSH-verified machines. The CI runner is separate from shell and coding-agent sessions. GitHub's official runner executes the workflow; the gateway manages its lifecycle. Other CI providers can be added later. This feature does not yet wake or suspend a machine automatically.

## Security and scope

CI workflows execute repository code. Use a dedicated machine or a dedicated SSH account with no personal files, repository credentials, SSH agent forwarding, or administrator access. The initial integration deliberately refuses public and internal repositories. Organization runners must belong to a group restricted to selected repositories with public repositories disallowed. Verify the selected repositories and workflows are trusted, including dependencies and third-party actions. A container improves isolation but does not create a network security boundary; do not run untrusted code on your LAN. Do not mount the host Docker socket, host credentials, or home directories into the runner.

## Enable GitHub Actions

1. Register the target machine and verify SSH. Click **Check now** to refresh detected tools.
2. In GitHub, create a scoped, expiring [fine-grained token](https://docs.github.com/en/authentication/keeping-your-account-and-data-secure/managing-your-personal-access-tokens). For a private repository select that repository with **Administration: Read and write**. For an organization runner use **Self-hosted runners: Read and write** and configure a runner group with selected private repositories only. The token for that group must be able to read it. An appropriately scoped GitHub App installation token also works until it expires. Do not paste the token in a terminal command or journal.
3. In the machine's **CI Runners** section, choose **Configure runner**, the GitHub scope and runner mode. Enter optional labels, the access token, and a fresh authenticator code. Confirm the trusted-workflow acknowledgement and enable. The token is retained only in gateway process memory for this activation, never in the browser's storage, database, runner command, or response. The gateway makes calls only to the fixed GitHub HTTPS API, with redirects and proxies disabled.
4. Add a job to a trusted workflow using the reserved per-machine label from the configuration pane. For example, machine ID 7:

```yaml
jobs:
  build:
    runs-on: [self-hosted, lan-c0d3r-7]
    steps:
      - uses: actions/checkout@v6
      - run: make test
```

The gateway asks GitHub to create a [just-in-time configuration](https://docs.github.com/en/rest/actions/self-hosted-runners) for an ephemeral runner. Each registration handles at most one job and is revoked when its command ends. While enabled, a fresh runner is created for the next job, with a new identity and clean runtime. Labels include `self-hosted`, `lan-c0d3r`, `lan-c0d3r-<machine-id>` and the actual execution OS and architecture. The initial integration supports x64 and ARM64, and rejects reserved platform labels in custom input.

### Container mode (default, Linux or macOS with a local Docker-compatible context)

Install and start Docker or a compatible local VM (for example Colima) yourself. Choose a detected context that points to a local Unix socket. The gateway pulls the official `ghcr.io/actions/actions-runner:latest` image, locks the activation to its inspected image ID and verifies it matches Linux and the detected host architecture. Each job gets a fresh container running as the image's non-root runner, dropping capabilities and preventing privilege escalation. No Docker socket, host paths or persistent data are mounted. Docker-in-Docker, job/service containers, and Docker container actions are therefore not supported in this initial isolated mode. The container runs Linux workflows even on a Mac. It intentionally does not auto-install or start Docker.

### Native mode (Linux, macOS, Windows)

For Xcode or Windows-native compilation, use the official runner on a dedicated, non-administrator SSH account. Download the matching release archive from [actions/runner](https://github.com/actions/runner/releases/latest), check its published SHA-256, then unpack it **without configuring it** into the following path on the target:

- Linux and macOS: `~/.local/share/lan-c0d3r/ci/github-template`
- Windows: `%LOCALAPPDATA%\lan-c0d3r\ci\github-template`

The folder must contain `run.sh` or `run.cmd`, respectively, and cannot already be registered. Install any native prerequisites yourself. At enable time the gateway checks this template and copies it into a fresh private directory for each job, then launches the official `run` entry point using the one-time JIT data over verified SSH standard input. The gateway installs no system service and runs no sudo commands. Native mode has no container isolation: repository code can access that account's files and permissions. Do not put unrelated SSH or agent credentials under this account. Keep the runner archive current according to GitHub's update requirements.

## Disable and status

- **Starting:** scope verification, image preparation or registration.
- **Idle / Running job:** GitHub reports the registered slot online and available or busy.
- **Unknown:** the provider status check failed. It does not imply the runner stopped.
- **Disable:** stop issuing any further JIT registrations, leaving the current registered slot alone so an in-flight job is not interrupted. GitHub has no race-free pause for a registered idle runner, so an already registered idle slot can still pick up at most one final job; the UI reports **Draining** until it exits.
- **Revoke now:** a separate, fresh-code protected operation that revokes the exact JIT registration and stops its owned container, if applicable. It can interrupt a job. A native process may still unwind after SSH closes. The UI never silently kills a busy job on Disable.
- **Disabled:** the gateway has no active slot manager for this machine. A gateway restart or expired token stops automatic re-arming; enter a new token to enable again. A previously registered slot may finish its single job after an abrupt gateway shutdown. Confirm its status in GitHub before changing the machine. A fixed per-machine container name or private native lock prevents starting a duplicate local runner after an interruption. If a native lock remains, verify the previous runner is gone before manually removing `github-active` from the CI folder; never remove a live lock.

While the gateway is actively managing a runner, machine editing, deleting and explicitly sleeping via lan-c0d3r are blocked. OS-level power policy is not changed. The user must ensure the target stays awake during jobs. The gateway does not retain or show workflow logs or secrets. Check the workflow's logs in GitHub and the official runner diagnostics on the dedicated host. CI container and native runner setup is separate from a machine's existing agents and sessions.

The next phase can add on-demand Wake-on-LAN and power management from queue events, and additional providers with their own registration and pause semantics.
