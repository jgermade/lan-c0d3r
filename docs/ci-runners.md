# CI runners on your LAN

lan-c0d3r can enable GitHub Actions, GitLab CI, Gitea Actions or Forgejo Actions self-hosted runners on registered, SSH-verified machines. The CI runner is separate from shell and coding-agent sessions. The Runners section has a four-column layout like Sessions; choose one active provider per machine to avoid resource contention; the official provider runner executes the workflow and the gateway manages its lifecycle. This feature does not yet wake or suspend a machine automatically.

## Security and scope

CI workflows execute repository code. Use a dedicated machine or a dedicated SSH account with no personal files, repository credentials, SSH agent forwarding, or administrator access. The initial integration deliberately refuses public and internal repositories. Organization runners must belong to a group restricted to selected repositories with public repositories disallowed. Verify the selected repositories and workflows are trusted, including dependencies and third-party actions. A container improves isolation but does not create a network security boundary; do not run untrusted code on your LAN. Do not mount the host Docker socket, host credentials, or home directories into the runner.

## Choose how to authenticate

There are two paths for all four providers. **Connected application** is
recommended; **Access token** keeps the original manual, per-activation
workflow. On a machine click Configure, choose authentication, privately
select the repository or enter its identifier, select execution mode, and
acknowledge the trust boundary. **Enable runner** opens a separate TOTP
step-up sheet (the code from lan-c0d3r, not the CI provider). The application
connection never gives a runner access to the gateway's provider credential.

Use **Settings → Integrations** to manage application connections. Changes
require a signed-in device, fresh TOTP and idle CI runners. Existing manually
entered management tokens and per-slot runner tokens remain memory-only.
GitHub App private keys, OAuth client/refresh credentials, and the Forgejo
issuer key are saved only in the gateway's owner-only database (0700 data
directory / 0600 database), just as its SSH keys are. Short-lived access
tokens are renewed and cached only in memory. Treat database backups as
secrets. Disconnect removes local credentials; revoke the installation or
OAuth/Authorized Integration on the provider as well, especially before
decommissioning the gateway. A failed authorization or renewal is not an
instruction to replay any runner action.

- **GitHub:** Connect application creates a GitHub App from a manifest,
  then redirects you to install it on selected repositories or an
  organization. The App is private by default; opt into a public App if you
  need to install it across multiple accounts. Only installations verified
  through your device-bound callback are accepted. Repository administration
  (write), organization self-hosted runners (write) and metadata (read)
  are requested, with webhooks disabled. The gateway mints scoped
  installation tokens as needed. In **Private repository**, type part of
  the owner or repository name and select a suggestion. The list includes
  private repositories granted to the connected installations. Public and
  internal repositories are excluded. If a repository is missing, choose
  **Check app access**, review the installation on its owner account and
  choose **Reload** in the dialog after updating access.
  [GitHub runner API](https://docs.github.com/en/rest/actions/self-hosted-runners).
- **GitLab:** create a confidential [OAuth application](https://docs.gitlab.com/integration/oauth_provider/)
  on gitlab.com with the redirect URI displayed by the gateway. Select only
  `read_api`, `create_runner` and `manage_runner`. Enter the application ID
  and secret, then authorize it in GitLab. The gateway lists private projects
  where the connected account can manage runners, and refreshes the OAuth
  token. Private project-only execution remains unchanged.
- **Gitea:** application authorization requires the scoped OAuth implementation
  in Gitea 1.27 or later. Create a confidential [OAuth application](https://docs.gitea.com/development/oauth2-provider/)
  with the displayed redirect URI on the trusted HTTPS instance and authorize
  `read:user`, `write:repository`. Use a dedicated non-site-administrator
  account with repository administration rights only for trusted projects.
  Older Gitea can still use the manual token.
- **Forgejo:** on Forgejo 16 or later, use [Authorized Integrations (Generic JWT)](https://forgejo.org/docs/latest/user/api/authorized-integrations/).
  Prepare the issuer in Settings, using the existing HTTPS gateway address.
  Forgejo must be able to reach it with a trusted certificate. No tunnel is
  started automatically; public metadata and the public verification key are
  served only, never a token issuance endpoint. In Forgejo create a Generic
  JWT integration with the shown issuer and exact subject rule, select
  `read:user` and `write:repository` for all repositories of a dedicated
  non-site-administrator account with administration rights only on the
  intended private repositories. Repository-specific grants restrict user
  discovery and administration. Paste the generated audience (not a secret)
  back into lan-c0d3r and verify. The gateway generates five-minute Ed25519
  JWTs; broad Forgejo OAuth grants are intentionally not supported. The
  application path is experimental until verified against a real Forgejo
  deployment; the manual token remains available.

Authorization returns to the same gateway origin and device through expiring,
one-use state. OAuth uses PKCE. The external redirect lands on the SPA and the
browser makes the authenticated same-origin completion request; the device
cookie remains SameSite=Strict.

## Enable GitHub Actions

1. Register the target machine and verify SSH. Click **Check now** to refresh detected tools.
2. Connect a GitHub App as described above, or for the manual path create a scoped, expiring [fine-grained token](https://docs.github.com/en/authentication/keeping-your-account-and-data-secure/managing-your-personal-access-tokens). For a private repository select that repository with **Administration: Read and write**. For an organization runner use **Self-hosted runners: Read and write** and configure a runner group with selected private repositories only. The token for that group must be able to read it. An appropriately scoped GitHub App installation token also works until it expires. Do not paste the token in a terminal command or journal.
3. In the machine's **Runners** section, choose **Configure** on the **GitHub Actions** card, then the scope and runner mode. Enter optional labels, select the connected application or enter its manual access token. Confirm trusted workflows, then enter a fresh authenticator code in the step-up sheet. A manual token is retained only in gateway process memory for this activation, never in the browser's storage, database, runner command, or response. The gateway makes calls only to the fixed GitHub HTTPS API, with redirects and proxies disabled.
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

## Enable GitLab CI (gitlab.com)

GitLab uses a different registration flow, the [runner creation API](https://docs.gitlab.com/api/users/#create-a-runner-linked-to-a-user). The first GitLab adapter deliberately supports **private projects on gitlab.com only** (not instance/group runners or arbitrary self-managed server URLs). The gateway checks the project visibility before every allocation. Runners are locked to that project, require matching tags and only accept protected branches/tags. Do not allow untrusted merge-request pipelines or untrusted code on the runner, even with protected refs. Use a dedicated machine/account and keep the GitLab project private while enabled.

1. Connect the GitLab OAuth application above, or for the manual path open the private project and copy its numeric **Project ID**. Create an expiring access token with `read_api`, `create_runner` and `manage_runner`, with the Owner role for this project and permission to create project runners. Prefer a project-scoped token where your GitLab plan permits it. The management token stays in gateway memory only, and the gateway only calls the fixed `https://gitlab.com/api/v4` endpoint, with redirects and proxies disabled.
2. Manually download a current, matching [official GitLab Runner binary](https://docs.gitlab.com/runner/install/) (17.1 or later for `run-single` configuration file support). Verify its published checksum. Use the dedicated non-administrator SSH account in both modes. Copy the executable rather than installing or registering a service:
   - Linux/macOS: `~/.local/share/lan-c0d3r/ci/gitlab-template/gitlab-runner` (make it executable).
   - Windows: `%LOCALAPPDATA%\lan-c0d3r\ci\gitlab-template\gitlab-runner.exe`.
   - Ensure Git and the required shell are installed (Bash on Unix, Windows PowerShell on Windows). Keep the runner up to date; the gateway does not install or upgrade it.
3. In **Runners**, choose **Configure** on the **GitLab CI** card (gitlab.com), choose a project from the connected application or enter its ID and manual access token. Choose the execution mode and optional tags, confirm trust, and enable with fresh TOTP.
4. A pipeline on a protected ref can target the machine using the automatically assigned tag. Example for machine ID 7:

```yaml
build:
  tags: [lan-c0d3r-7]
  image: alpine:3.22
  script:
    - echo "Running on my LAN machine"
```

GitLab uses **tags**, not `runs-on`. Tags include `lan-c0d3r`, `lan-c0d3r-<machine-id>`, the actual execution OS/architecture and custom tags. The gateway creates a distinct project runner and sends only the per-slot runner authentication credential over pinned SSH stdin. The native runner manager writes a private temporary `config.toml` in a fresh workspace, runs [`run-single --max-builds 1 --wait-timeout 60`](https://docs.gitlab.com/runner/commands/#gitlab-runner-run-single), and removes the workspace on normal exit; the gateway deletes that registration. An idle slot cycles after its wait timeout. Unlike GitHub JIT, the one-job limit is enforced by the GitLab Runner process, not by a one-use server credential; the registration must be deleted to invalidate its token. Jobs have a one-hour maximum timeout. Re-enabling creates new registrations, not a persistent GitLab service. Normal runner diagnostics are available through GitLab job logs; do not share native configuration or runner tokens.

### GitLab Docker mode (default on Linux and macOS)

The official native manager uses GitLab's [Docker executor](https://docs.gitlab.com/runner/executors/docker/), unlike the GitHub runner container. Choose a detected local Unix Docker context with a matching Linux architecture (e.g. Colima). The manager needs Docker daemon access; that permission is effectively privileged on the daemon host, so dedicate the machine or VM and do not give that account unrelated credentials. The **job and service containers** are non-privileged, with no configured host mounts, no Docker socket, disabled runner cache volumes and `no-new-privileges`. Jobs can choose their own image or default to `alpine:3.22`; they cannot use privileged Docker-in-Docker. Docker's normal filesystem isolation is not a LAN-network firewall. This allows GitLab's standard container jobs/services, not native macOS/Windows workloads.

### GitLab native mode (Linux, macOS, Windows)

The shell executor runs directly as the dedicated non-administrator SSH account. It is not a sandbox: trusted jobs can read or change that account's files, including its temporary runner token, so use a disposable account without unrelated secrets and only your own protected refs. Native jobs ignore the job `image` field. The gateway installs no system or user service and does not change PATH, firewall, power policy or Docker settings.

## Enable Gitea Actions (self-managed HTTPS instance)

Gitea is commonly self-hosted. This adapter uses the repository runner API in Gitea 1.26+ and the current [Gitea Runner 5.x](https://docs.gitea.com/runner/). It only supports **private repository-level runners**, with an explicitly entered HTTPS origin (for example `https://git.example.com:8443`, without a subpath, username, query or fragment). The gateway verifies the project's privacy and administrator access before each registration. The origin and DNS addresses are pinned for the activation, TLS validation is mandatory, loopback/link-local/metadata addresses are rejected, and neither redirects nor proxies are used. Private LAN IPs are permitted if TLS is trusted on both gateway and target. Do not enter an untrusted instance.

1. In Gitea, enable Actions on the private repository. Connect the scoped OAuth application or create a manual scoped access token with repository write permission under a repository administrator account. Use only a trusted instance and trusted workflows; do not allow unreviewed pull-request code to execute on a LAN runner.
2. Manually download a current matching [official Gitea Runner 5.x binary](https://docs.gitea.com/runner/installation/binary/) and verify its published checksum. On a dedicated non-administrator SSH account, copy it to `~/.local/share/lan-c0d3r/ci/gitea-template/gitea-runner` (Linux/macOS, executable) or `%LOCALAPPDATA%\lan-c0d3r\ci\gitea-template\gitea-runner.exe` (Windows). Prepare Git and native workflow tools yourself. The gateway never installs the binary or starts a service.
3. In the **Runners** section choose the **Gitea Actions** card, select the connected application and repository or enter the HTTPS origin, owner, repository and scoped access token. Enter optional labels. Select the local Docker context or dedicated native mode, acknowledge the trust boundary and enter a fresh TOTP code. The manual access token stays only in gateway memory. Neither manual nor application management credentials are sent to the target.
4. A trusted workflow in `.gitea/workflows/` can use the per-machine label, for example:

```yaml
name: LAN build
on: [push]
jobs:
  build:
    runs-on: lan-c0d3r-7
    steps:
      - run: echo "Running on my LAN machine"
```

The gateway obtains the **repository registration token** only from the scoped Gitea API. It sends it over verified SSH stdin to a private per-slot workspace. The official runner registers with `--ephemeral --token-file`, removes the registration token file before starting the daemon and accepts at most one job. Each new job receives a new named runner registration and private workspace; the gateway identifies the exact registration by its random name within the repository, then manages its ID. On Docker mode every label maps to `docker://docker.gitea.com/runner-images:ubuntu-latest`; native labels map to `host`. `lan-c0d3r`, `lan-c0d3r-<machine-id>`, execution OS/architecture and custom labels are available. The runner capacity is one and its configured job timeout is one hour.

Docker mode requires an existing working local Unix Docker context on Linux/macOS, matching architecture and a dedicated account with access to that daemon. Runner 5.x is required for unsafe workflow container option filtering. Job and service containers have no configured host mounts, no Docker socket, no privileged mode and no shared cache. The Docker daemon permission held by the native runner manager is privileged in practice; a dedicated VM/host is recommended. Native mode (Linux/macOS/Windows) is not a sandbox and jobs can access that account's files. Do not use personal credentials. Gitea's registration token may be reusable; if a registration is interrupted before cleanup, rotate that repository's registration token in Gitea and remove the abandoned private `gitea-active` directory only after confirming the runner is stopped.

Disable stops new allocations, disables the current exact registration in Gitea, waits for an accepted job to finish, and revokes an idle registration only after two confirmed disabled/online/idle observations with no in-progress job for that runner. Revoke now requires fresh TOTP and may interrupt work; the native manager may unwind after SSH closes. If provider status is unavailable, the UI stays unverified/draining instead of pretending the runner stopped. The same real-hardware verification is still required as for the other providers.

## Enable Forgejo Actions (self-managed HTTPS instance)

Forgejo uses its own [ephemeral registration API and one-job command](https://forgejo.org/2026-04-release-v15-0/#ephemeral-runners), rather than the Gitea registration token. Use a current Forgejo server with the modern repository runner creation and queue job-handle API (Forgejo 15+ with job handles, current release recommended) and current official Forgejo Runner 13.x. Only private repository-level runners are supported. As with Gitea, enter a trusted HTTPS instance origin (no subpath, credentials or query); the gateway pins DNS addresses and validates TLS, refuses special-purpose addresses and redirects/proxies, and makes requests only to the scoped repository API.

1. Enable Actions on the private repository. Connect the Forgejo Authorized Integration above, or create an expiring manual access token with `write:repository` and repository administrator permission. Prefer repository-specific permissions where they allow the runner APIs. If the provider restricts administration with specific-repository tokens, use a dedicated non-site-administrator account with rights only to the intended repositories rather than widening a personal token. Open the **Forgejo Actions** card, select the connected repository or enter its HTTPS origin, owner, name and manual token, choose optional labels, acknowledge trusted workflows and confirm with fresh TOTP.
2. **Container mode (default, Linux or macOS with a working local Linux Docker context):** the gateway pulls and uses the inspected immutable image ID of the official `data.forgejo.org/forgejo/runner:13` image. Only the ephemeral runner manager receives the local Docker daemon socket. The job/service/action containers do not receive it, have no configured host mounts and run without privileged mode. Job images default to `node:24-bookworm`. The manager's daemon access is effectively privileged on the daemon host; use a dedicated machine or VM and no unrelated credentials. A local Unix socket accessible inside the daemon VM is required (for macOS/Colima, `/var/run/docker.sock` in the Linux VM). The manager container is not a network security boundary.
3. **Native mode (Linux only):** verify the signature of a current [official Forgejo Runner binary](https://forgejo.org/docs/latest/admin/actions/installation/binary/) with `one-job --handle` support, then copy it to `~/.local/share/lan-c0d3r/ci/forgejo-template/forgejo-runner` (executable, dedicated non-administrator SSH account). Prepare Git and native workflow tools yourself. The official native runner supports Linux; macOS uses the container mode, and Windows is not supported by this adapter. Native jobs can access the account's files and are trusted-code-only. The gateway installs no binary or service in native mode.
4. Use `.forgejo/workflows/` and a matching reserved label in a trusted workflow, for example:

```yaml
name: LAN build
on: [push]
jobs:
  build:
    runs-on: lan-c0d3r-7
    steps:
      - run: echo "Running on my LAN machine"
```

Unlike the other providers, Forgejo uses its pending job API: while enabled the gateway polls the private repository for compatible waiting job handles, with no registered runner while idle. It creates a new ephemeral runner using `POST /actions/runners`, verifies repository ID, UUID and ephemeral mode, and launches the official `one-job --handle` for that specific job. This avoids orphan idle registrations and cannot take an unrelated queued job with that credential. The runtime management token stays in gateway memory; the per-job token is delivered on verified SSH stdin to a private 0600 token file, used via `--token-url`, and cleaned on normal exit. Forgejo deletes ephemeral registrations after execution; lan-c0d3r also removes its exact registration if necessary. Disable stops polling/allocating immediately when idle, or lets the selected in-flight job finish. Revoke now requires fresh TOTP and may interrupt work. After a force stop or abrupt failure, check the exact runner registration and any remaining job containers/processes on the dedicated host. Auto wake/suspend is not yet implemented.

## Disable and status

- **Starting:** scope verification, image preparation or registration.
- **Idle / Running job:** GitHub reports the registered slot online and available or busy.
- **Unknown:** the provider status check failed. It does not imply the runner stopped.
- **Disable:** stop issuing new registrations. Forgejo stops queue dispatch and drains an already allocated job; no runner is registered while idle. GitLab also pauses the exact current runner via its API, allowing an accepted job to finish; an idle manager exits after its wait timeout (plus any long-poll delay). If pause fails or races with an accepted job, the current slot may still run one last job. Gitea disables its exact registration and waits for an accepted job, or two disabled/online/idle observations with no assigned in-progress job before deleting it. GitHub has no race-free pause for a registered idle runner, so its already registered slot may also pick up at most one final job. The UI reports **Draining** until it exits.
- **Revoke now:** a separate, fresh-code protected operation that revokes the exact registration and stops its owned GitHub or Forgejo manager container, if applicable. GitLab uses a native manager in both modes; revocation blocks new jobs and closes its SSH session, but cannot guarantee the immediate termination of an already accepted job or its containers. It can interrupt a job. A native process may still unwind after SSH closes. The UI never silently kills a busy job on Disable.
- **Disabled:** the gateway has no active slot manager for this machine. A gateway restart or expired token stops automatic re-arming; enter a new token to enable again. A previously registered slot may finish its single job after an abrupt gateway shutdown. Confirm its status in GitHub before changing the machine. A fixed per-machine container name or private native lock prevents starting a duplicate local runner after an interruption. If a native lock remains, verify the previous runner is gone before manually removing `github-active`, `gitlab-active` or `gitea-active` from the CI folder; never remove a live lock. After an abrupt GitLab gateway/host failure, explicitly check and delete the orphan registration in GitLab (the offline runner token is not automatically revoked by GitLab), then remove any abandoned private `gitlab-run.*` workspace on the dedicated host. Confirm the previous provider is stopped before switching providers after a gateway restart.

While the gateway is actively managing a runner, machine editing, deleting and explicitly sleeping via lan-c0d3r are blocked. OS-level power policy is not changed. The user must ensure the target stays awake during jobs. The gateway does not retain or show workflow logs or secrets. Check the workflow's logs in GitHub and the official runner diagnostics on the dedicated host. CI container and native runner setup is separate from a machine's existing agents and sessions.

The next phase can add on-demand Wake-on-LAN and power management from queue events, and additional providers with their own registration and pause semantics.
