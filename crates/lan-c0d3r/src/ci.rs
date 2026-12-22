//! Explicit, per-machine CI runners. GitHub JIT and GitLab run-single slots
//! manage one job per registration. Manual management and per-slot credentials
//! are memory-only; application signing/refresh credentials are kept in the
//! gateway's private database and mint short-lived management credentials.
//! No provider management credential is placed in remote commands.

mod forgejo;
mod gitea;
mod gitlab;
pub mod integrations;
use integrations::{Credential, Integrations};

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::watch;

use crate::access::Access;
use crate::detect::Capabilities;
use crate::machines::Machine;
use crate::remote::RemoteCommand;
use crate::ssh::Session;

const IMAGE: &str = "ghcr.io/actions/actions-runner:latest";
const MAX_API_BODY: usize = 512 * 1024;
const API_TIMEOUT: Duration = Duration::from_secs(15);
const RUN_TIMEOUT: Duration = Duration::from_secs(6 * 24 * 3600);
const MAX_ACTIVE: usize = 8;

type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Container,
    Native,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Scope {
    ForgejoRepository {
        instance: String,
        owner: String,
        repository: String,
    },
    GiteaRepository {
        instance: String,
        owner: String,
        repository: String,
    },
    GitlabProject {
        project_id: u64,
    },
    Repository {
        owner: String,
        repository: String,
    },
    Organization {
        owner: String,
        runner_group_id: u64,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub scope: Scope,
    pub mode: Mode,
    #[serde(default)]
    pub labels: Vec<String>,
    /// A detected, explicitly chosen local Docker context. Native mode ignores it.
    pub docker_context: Option<String>,
}

fn identifier(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value != "."
        && value != ".."
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn reserved_label(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "self-hosted" | "linux" | "macos" | "windows" | "x64" | "arm" | "arm64" | "lan-c0d3r"
    ) || lower.starts_with("lan-c0d3r-")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Github,
    Gitlab,
    Gitea,
    Forgejo,
}

impl Scope {
    fn provider(&self) -> Provider {
        match self {
            Self::GitlabProject { .. } => Provider::Gitlab,
            Self::GiteaRepository { .. } => Provider::Gitea,
            Self::ForgejoRepository { .. } => Provider::Forgejo,
            _ => Provider::Github,
        }
    }
    fn prefix(&self) -> Result<String> {
        match self {
            Scope::GiteaRepository {
                instance,
                owner,
                repository,
            }
            | Scope::ForgejoRepository {
                instance,
                owner,
                repository,
            } => {
                gitea::origin(instance)?;
                if !identifier(owner, 100) || !identifier(repository, 100) {
                    return Err("Use a valid owner and private repository.".into());
                }
                Ok(format!("/api/v1/repos/{owner}/{repository}"))
            }
            Scope::GitlabProject { project_id } if *project_id > 0 => {
                Ok(format!("/projects/{project_id}"))
            }
            Scope::Repository { owner, repository }
                if identifier(owner, 39) && identifier(repository, 100) =>
            {
                Ok(format!("/repos/{owner}/{repository}"))
            }
            Scope::Organization {
                owner,
                runner_group_id,
            } if identifier(owner, 39) && *runner_group_id > 0 => Ok(format!("/orgs/{owner}")),
            _ => Err(
                "Use a valid GitHub owner/repository or organization and runner group ID.".into(),
            ),
        }
    }

    fn group(&self) -> u64 {
        match self {
            Scope::GitlabProject { .. }
            | Scope::GiteaRepository { .. }
            | Scope::ForgejoRepository { .. } => {
                unreachable!("Not a GitHub runner scope")
            }
            Scope::Repository { .. } => 1,
            Scope::Organization {
                runner_group_id, ..
            } => *runner_group_id,
        }
    }
}

impl Config {
    pub fn validate(&self) -> Result<()> {
        self.scope.prefix()?;
        if self.labels.len() > 12
            || self
                .labels
                .iter()
                .any(|label| !identifier(label, 63) || reserved_label(label))
        {
            return Err("Use at most 12 custom labels containing letters, digits, dot, underscore or hyphen; platform and lan-c0d3r labels are reserved.".into());
        }
        if self.mode == Mode::Container
            && !self
                .docker_context
                .as_deref()
                .is_some_and(|c| identifier(c, 80))
        {
            return Err("Choose a detected local Docker context.".into());
        }
        Ok(())
    }
}

/// Registry operations are deliberately limited to GitHub's fixed HTTPS API.
/// Redirects, system proxies, arbitrary URLs and raw provider error bodies are
/// forbidden so the credential is not disclosed in redirects or logs.
struct Github {
    client: reqwest::Client,
    api_base: String,
    scope: Scope,
    prefix: String,
    token: Credential,
}

#[derive(Deserialize)]
struct Jit {
    runner: RemoteRunner,
    encoded_jit_config: String,
}

#[derive(Deserialize)]
struct RemoteRunner {
    id: u64,
    status: String,
    busy: bool,
}

impl Github {
    fn new(scope: Scope, token: Credential) -> Result<Self> {
        if !token.valid_manual(false) {
            return Err(
                "Enter a GitHub access token with runner administration permission.".into(),
            );
        }
        crate::tunnel::https::install_crypto_provider();
        let client = reqwest::Client::builder()
            .https_only(true)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(API_TIMEOUT)
            .user_agent(concat!("lan-c0d3r/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|_| "Could not initialize the GitHub API client.".to_string())?;
        let prefix = scope.prefix()?;
        Ok(Self {
            client,
            api_base: "https://api.github.com".into(),
            scope,
            prefix,
            token,
        })
    }

    async fn request(
        &self,
        method: reqwest::Method,
        suffix: &str,
        body: Option<Value>,
    ) -> Result<Option<Value>> {
        let mut req = self
            .client
            .request(method, format!("{}{}{suffix}", self.api_base, self.prefix))
            .bearer_auth(self.token.value().await?)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2026-03-10");
        if let Some(body) = body {
            req = req
                .header("Content-Type", "application/json")
                .body(body.to_string());
        }
        let mut response = req
            .send()
            .await
            .map_err(|_| "Could not reach the GitHub API.".to_string())?;
        let status = response.status();
        if status.as_u16() == 404 {
            return Ok(None);
        }
        if !status.is_success() {
            return Err(format!(
                "GitHub runner API returned HTTP {}. Check the token scope, runner group and permissions.",
                status.as_u16()
            ));
        }
        if status.as_u16() == 204 {
            return Ok(Some(Value::Null));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "GitHub returned an incomplete response.".to_string())?
        {
            if chunk.len() > MAX_API_BODY - bytes.len() {
                return Err("GitHub runner response exceeds the size limit.".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| "GitHub returned an invalid response.".into())
    }

    async fn verify_scope(&self) -> Result<()> {
        // Never allow jobs from an untrusted public repository. Organization
        // groups must restrict their repository access explicitly and disallow public repositories.
        match self.scope {
            Scope::GitlabProject { .. }
            | Scope::GiteaRepository { .. }
            | Scope::ForgejoRepository { .. } => {
                return Err("Invalid GitHub scope.".into());
            }
            Scope::Repository { .. } => {
                let info = self
                    .request(reqwest::Method::GET, "", None)
                    .await?
                    .ok_or("GitHub repository not found.")?;
                if info.get("private").and_then(Value::as_bool) != Some(true)
                    || info.get("visibility").and_then(Value::as_str) == Some("internal")
                {
                    return Err("Only private repositories are supported. Public pull requests must not run on a LAN runner.".into());
                }
            }
            Scope::Organization {
                runner_group_id, ..
            } => {
                let info = self
                    .request(
                        reqwest::Method::GET,
                        &format!("/actions/runner-groups/{runner_group_id}"),
                        None,
                    )
                    .await?
                    .ok_or("GitHub runner group not found.")?;
                if info
                    .get("allows_public_repositories")
                    .and_then(Value::as_bool)
                    != Some(false)
                    || info.get("visibility").and_then(Value::as_str) != Some("selected")
                {
                    return Err("Choose an organization runner group restricted to selected private repositories, with public repositories disallowed.".into());
                }
            }
        }
        Ok(())
    }

    async fn create(&self, name: &str, labels: &[String]) -> Result<Jit> {
        let value = self.request(reqwest::Method::POST, "/actions/runners/generate-jitconfig", Some(json!({
            "name": name, "runner_group_id": self.scope.group(), "labels": labels, "work_folder": "_work"
        }))).await?.ok_or("GitHub runner target not found.")?;
        let jit: Jit = serde_json::from_value(value)
            .map_err(|_| "GitHub returned an invalid runner configuration.".to_string())?;
        if jit.runner.id == 0
            || jit.encoded_jit_config.is_empty()
            || jit.encoded_jit_config.len() > 256 * 1024
            || !jit
                .encoded_jit_config
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'_' | b'-'))
        {
            if jit.runner.id > 0 {
                let _ = self.remove(jit.runner.id).await;
            }
            return Err("GitHub returned an invalid JIT configuration.".into());
        }
        Ok(jit)
    }

    async fn status(&self, id: u64) -> Result<Option<RemoteRunner>> {
        let response = self
            .request(
                reqwest::Method::GET,
                &format!("/actions/runners/{id}"),
                None,
            )
            .await?;
        response
            .map(|value| {
                serde_json::from_value(value)
                    .map_err(|_| "Invalid GitHub runner status.".to_string())
            })
            .transpose()
    }

    async fn remove(&self, id: u64) -> Result<()> {
        self.request(
            reqwest::Method::DELETE,
            &format!("/actions/runners/{id}"),
            None,
        )
        .await?;
        Ok(())
    }
}

/// The registry manages only provider credentials and metadata; the SSH slot
/// manager owns runtime, trust checks and lifecycle for both providers.
enum Registry {
    Forgejo(forgejo::Forgejo),
    Gitea(gitea::Gitea),
    Github(Github),
    Gitlab(gitlab::Gitlab),
}

impl Registry {
    fn new(scope: Scope, token: Credential) -> Result<Self> {
        match scope {
            Scope::ForgejoRepository {
                instance,
                owner,
                repository,
            } => Ok(Self::Forgejo(forgejo::Forgejo::new(
                &instance,
                &owner,
                &repository,
                token,
            )?)),
            Scope::GiteaRepository {
                instance,
                owner,
                repository,
            } => Ok(Self::Gitea(gitea::Gitea::new(
                &instance,
                &owner,
                &repository,
                token,
            )?)),
            Scope::GitlabProject { project_id } => {
                Ok(Self::Gitlab(gitlab::Gitlab::new(project_id, token)?))
            }
            _ => Ok(Self::Github(Github::new(scope, token)?)),
        }
    }
    async fn verify_scope(&self) -> Result<()> {
        match self {
            Self::Gitea(_) | Self::Forgejo(_) => unreachable!("Provider has its own lifecycle"),
            Self::Github(x) => x.verify_scope().await,
            Self::Gitlab(x) => x.verify_scope().await,
        }
    }
    async fn create(&self, name: &str, labels: &[String]) -> Result<Jit> {
        match self {
            Self::Gitea(_) | Self::Forgejo(_) => unreachable!("Provider has its own lifecycle"),
            Self::Github(x) => x.create(name, labels).await,
            Self::Gitlab(x) => x.create(name, labels).await,
        }
    }
    async fn status(&self, id: u64) -> Result<Option<RemoteRunner>> {
        match self {
            Self::Gitea(_) | Self::Forgejo(_) => unreachable!("Provider has its own lifecycle"),
            Self::Github(x) => x.status(id).await,
            Self::Gitlab(x) => x.status(id).await,
        }
    }
    async fn remove(&self, id: u64) -> Result<()> {
        match self {
            Self::Gitea(_) | Self::Forgejo(_) => unreachable!("Provider has its own lifecycle"),
            Self::Github(x) => x.remove(id).await,
            Self::Gitlab(x) => x.remove(id).await,
        }
    }
    async fn pause(&self, id: u64) -> Result<()> {
        match self {
            Self::Gitea(_) | Self::Forgejo(_) => unreachable!("Provider has its own lifecycle"),
            Self::Github(_) => Ok(()),
            Self::Gitlab(x) => x.pause(id).await,
        }
    }
}

// Fixed remote scripts. Values are quoted by RemoteCommand; the one-time
// configuration is sent on raw stdin and read only into the official runner's
// ACTIONS_RUNNER_INPUT_JITCONFIG environment (not argv or Docker inspect).
const DOCKER_PREPARE: &str = r#"set -eu; d=$1; ctx=$2; host=$("$d" context inspect "$ctx" --format '{{.Endpoints.docker.Host}}'); case "$host" in unix://*) ;; *) exit 21;; esac; "$d" --context "$ctx" pull "$3" >&2; "$d" --context "$ctx" image inspect --format '{{.Os}}/{{.Architecture}} {{.Id}}' "$3""#;
const DOCKER_LAUNCH: &str = r#"set -eu; d=$1; ctx=$2; name=$3; image=$4; host=$("$d" context inspect "$ctx" --format '{{.Endpoints.docker.Host}}'); case "$host" in unix://*) ;; *) exit 21;; esac; exec "$d" --context "$ctx" run --rm -i --pull=never --name "$name" --label "lan-c0d3r.ci=$5" --cap-drop=ALL --security-opt no-new-privileges --user 1001:123 --workdir /home/runner "$image" /bin/bash -c 'IFS= read -r ACTIONS_RUNNER_INPUT_JITCONFIG; test -n "$ACTIONS_RUNNER_INPUT_JITCONFIG"; export ACTIONS_RUNNER_INPUT_JITCONFIG; exec ./run.sh'"#;
const DOCKER_STOP: &str = r#"set -eu; d=$1; ctx=$2; host=$("$d" context inspect "$ctx" --format '{{.Endpoints.docker.Host}}'); case "$host" in unix://*) ;; *) exit 21;; esac; name=$3; owner=$("$d" --context "$ctx" inspect --format '{{index .Config.Labels "lan-c0d3r.ci"}}' "$name" 2>/dev/null) || exit 0; test "$owner" = "$4"; "$d" --context "$ctx" rm -f "$name""#;
const NATIVE_CHECK: &str = r#"set -eu; test "$(id -u)" != 0; root="$HOME/.local/share/lan-c0d3r/ci"; for p in "$HOME/.local" "$HOME/.local/share" "$HOME/.local/share/lan-c0d3r" "$root" "$root/github-template"; do test -d "$p" && test ! -L "$p"; done; test -x "$root/github-template/run.sh"; test ! -e "$root/github-template/.runner"; test ! -e "$root/github-template/.credentials"; test ! -L "$root/github-template/.runner"; test ! -L "$root/github-template/.credentials"; test ! -e "$root/github-template/.credentials_rsaparams""#;
const NATIVE_LAUNCH: &str = r#"set -eu; umask 077; test "$(id -u)" != 0; root="$HOME/.local/share/lan-c0d3r/ci"; for p in "$HOME/.local" "$HOME/.local/share" "$HOME/.local/share/lan-c0d3r" "$root" "$root/github-template"; do test -d "$p" && test ! -L "$p"; done; src="$root/github-template"; test -x "$src/run.sh"; test ! -e "$src/.runner"; test ! -e "$src/.credentials"; test ! -L "$src/.runner"; test ! -L "$src/.credentials"; test ! -e "$src/.credentials_rsaparams"; lock="$root/github-active"; mkdir "$lock"; work=; trap 'test -z "$work" || rm -rf -- "$work"; rmdir "$lock"' EXIT; work=$(mktemp -d "$root/github-run.XXXXXXXX"); cp -R "$src/." "$work/"; cd "$work"; IFS= read -r ACTIONS_RUNNER_INPUT_JITCONFIG; test -n "$ACTIONS_RUNNER_INPUT_JITCONFIG"; export ACTIONS_RUNNER_INPUT_JITCONFIG; ./run.sh"#;
const WINDOWS_CHECK: &str = r#"$ErrorActionPreference='Stop'; $p=New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent()); if($p.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)){exit 2}; $root=Join-Path $env:LOCALAPPDATA 'lan-c0d3r\ci'; $src=Join-Path $root 'github-template'; foreach($path in @((Join-Path $env:LOCALAPPDATA 'lan-c0d3r'),$root,$src)){ $item=Get-Item -LiteralPath $path -Force; if(!$item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)){exit 3} }; if(!(Test-Path -LiteralPath (Join-Path $src 'run.cmd') -PathType Leaf) -or (Test-Path -LiteralPath (Join-Path $src '.runner')) -or (Test-Path -LiteralPath (Join-Path $src '.credentials'))){exit 4}"#;
const WINDOWS_LAUNCH: &str = r#"$ErrorActionPreference='Stop'; $p=New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent()); if($p.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)){exit 2}; $root=Join-Path $env:LOCALAPPDATA 'lan-c0d3r\ci'; $src=Join-Path $root 'github-template'; foreach($path in @((Join-Path $env:LOCALAPPDATA 'lan-c0d3r'),$root,$src)){ $item=Get-Item -LiteralPath $path -Force; if(!$item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)){exit 3} }; if(!(Test-Path -LiteralPath (Join-Path $src 'run.cmd') -PathType Leaf) -or (Test-Path -LiteralPath (Join-Path $src '.runner')) -or (Test-Path -LiteralPath (Join-Path $src '.credentials'))){exit 4}; $lock=Join-Path $root 'github-active'; New-Item -ItemType Directory -Path $lock | Out-Null; $work=Join-Path $root ('github-run.'+[Guid]::NewGuid().ToString('N')); New-Item -ItemType Directory -Path $work | Out-Null; function Remove-Tree($path){ $item=Get-Item -LiteralPath $path -Force; if($item.Attributes -band [IO.FileAttributes]::ReparsePoint){throw 'Reparse point in runner workspace'}; if($item.PSIsContainer){foreach($child in (Get-ChildItem -LiteralPath $path -Force)){Remove-Tree $child.FullName}}; Remove-Item -LiteralPath $path -Force }; $status=1; try { Get-ChildItem -LiteralPath $src -Force | ForEach-Object { Copy-Item -LiteralPath $_.FullName -Destination $work -Recurse -Force }; Set-Location -LiteralPath $work; $env:ACTIONS_RUNNER_INPUT_JITCONFIG=[Console]::In.ReadLine(); if(!$env:ACTIONS_RUNNER_INPUT_JITCONFIG){throw 'Missing JIT configuration'}; & (Join-Path $work 'run.cmd'); $status=$LASTEXITCODE } finally { Remove-Item Env:ACTIONS_RUNNER_INPUT_JITCONFIG -ErrorAction SilentlyContinue; Set-Location -LiteralPath $root; Remove-Tree $work; Remove-Item -LiteralPath $lock -Force }; exit $status"#;

fn sh(script: &'static str, args: &[&str]) -> Result<RemoteCommand> {
    let mut cmd = RemoteCommand::program("/bin/sh")
        .flag("-c")
        .arg(script)
        .map_err(|_| "Invalid fixed runner script.")?
        .arg("lan-c0d3r-ci")
        .map_err(|_| "Invalid runner command.")?;
    for arg in args {
        cmd = cmd
            .arg(arg)
            .map_err(|_| "Invalid runner command argument.")?;
    }
    Ok(cmd)
}

#[derive(Clone, Debug)]
enum Launcher {
    Gitlab(gitlab::Launcher),
    Container {
        docker: String,
        context: String,
        image: String,
    },
    Posix,
    Windows,
}

fn architecture(cap: &Capabilities) -> Result<&'static str> {
    match cap.arch.to_ascii_lowercase().as_str() {
        "x86_64" | "amd64" | "x64" => Ok("X64"),
        "arm64" | "aarch64" => Ok("ARM64"),
        _ => Err("CI runners are supported on x64 or ARM64 machines.".into()),
    }
}

fn native_os(cap: &Capabilities) -> Result<&'static str> {
    match cap.os.as_str() {
        "linux" => Ok("Linux"),
        "macos" => Ok("macOS"),
        "windows" => Ok("Windows"),
        _ => Err("Unsupported runner OS.".into()),
    }
}

fn validate_target(config: &Config, cap: &Capabilities) -> Result<()> {
    architecture(cap)?;
    native_os(cap)?;
    if config.scope.provider() == Provider::Forgejo
        && config.mode == Mode::Native
        && cap.os != "linux"
    {
        return Err("Forgejo native execution is supported only on Linux; use a Linux Docker context on macOS.".into());
    }
    if config.scope.provider() != Provider::Github
        && (cap.admin || cap.user.as_deref() == Some("root"))
    {
        return Err(
            "GitLab, Gitea and Forgejo require a dedicated, non-administrator SSH account.".into(),
        );
    }
    if config.mode == Mode::Container {
        if cap.os == "windows" {
            return Err("Use native mode on Windows. The isolated Linux container mode needs a Unix Docker socket.".into());
        }
        if cap.tools.docker.is_none()
            || !config
                .docker_context
                .as_ref()
                .is_some_and(|ctx| cap.docker_contexts.contains(ctx))
        {
            return Err("Detect a supported local Docker context first.".into());
        }
    } else if cap.admin || cap.user.as_deref() == Some("root") {
        return Err("Native mode requires a dedicated, non-administrator SSH account.".into());
    }
    Ok(())
}

impl Launcher {
    async fn prepare(session: &Session, config: &Config, cap: &Capabilities) -> Result<Self> {
        validate_target(config, cap)?;
        if config.scope.provider() == Provider::Gitlab {
            return Ok(Self::Gitlab(
                gitlab::Launcher::prepare(session, config, cap).await?,
            ));
        }
        if config.mode == Mode::Container {
            let docker = cap
                .tools
                .docker
                .as_ref()
                .ok_or("Docker is not detected.")?
                .path
                .clone();
            if !docker.starts_with('/') {
                return Err("Docker executable must be an absolute path.".into());
            }
            let context = config
                .docker_context
                .clone()
                .ok_or("No Docker context selected.")?;
            let cmd = sh(DOCKER_PREPARE, &[&docker, &context, IMAGE])?;
            let output = session
                .exec(&cmd, None, Duration::from_secs(600))
                .await
                .map_err(|_| "Could not prepare the official GitHub runner image through SSH.")?;
            if output.status != Some(0) {
                return Err("The selected Docker context must be a working local Unix socket. Could not pull the official runner image.".into());
            }
            let raw = std::str::from_utf8(&output.stdout)
                .map_err(|_| "Invalid Docker image response.")?;
            let (platform, image) = raw
                .trim()
                .split_once(' ')
                .ok_or("Invalid Docker image platform response.")?;
            let expected = if architecture(cap)? == "X64" {
                "linux/amd64"
            } else {
                "linux/arm64"
            };
            if platform != expected {
                return Err(
                    "The local Docker image architecture does not match the detected machine."
                        .into(),
                );
            }
            let image = image.to_owned();
            if !image
                .strip_prefix("sha256:")
                .is_some_and(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                return Err("Docker did not return an immutable image ID.".into());
            }
            Ok(Self::Container {
                docker,
                context,
                image,
            })
        } else {
            let launcher = if cap.os == "windows" {
                Self::Windows
            } else {
                Self::Posix
            };
            let cmd = match launcher {
                Self::Windows => RemoteCommand::windows_powershell(WINDOWS_CHECK),
                _ => sh(NATIVE_CHECK, &[])?,
            };
            let output = session
                .exec(&cmd, None, Duration::from_secs(15))
                .await
                .map_err(|_| "Could not verify the native runner template through SSH.")?;
            if output.status != Some(0) {
                return Err("Prepare a clean official GitHub runner template under the dedicated SSH user's lan-c0d3r CI directory; see the setup instructions.".into());
            }
            Ok(launcher)
        }
    }

    fn command(&self, local_name: &str, name: &str) -> Result<RemoteCommand> {
        match self {
            Self::Gitlab(launcher) => launcher.command(),
            Self::Container {
                docker,
                context,
                image,
            } => sh(DOCKER_LAUNCH, &[docker, context, local_name, image, name]),
            Self::Posix => sh(NATIVE_LAUNCH, &[]),
            Self::Windows => Ok(RemoteCommand::windows_powershell(WINDOWS_LAUNCH)),
        }
    }

    async fn force_stop(&self, session: &Session, local_name: &str, name: &str) -> Result<()> {
        if let Self::Container {
            docker, context, ..
        } = self
        {
            let cmd = sh(DOCKER_STOP, &[docker, context, local_name, name])?;
            let output = session
                .exec(&cmd, None, Duration::from_secs(20))
                .await
                .map_err(|_| "Could not confirm removal of the local runner container.")?;
            if output.status != Some(0) {
                return Err("Could not confirm removal of the local runner container.".into());
            }
        }
        Ok(())
    }
}

fn labels(config: &Config, cap: &Capabilities, machine: i64) -> Result<Vec<String>> {
    let os = if config.mode == Mode::Container {
        "Linux"
    } else {
        native_os(cap)?
    };
    let mut labels = vec![
        "self-hosted".into(),
        "lan-c0d3r".into(),
        format!("lan-c0d3r-{machine}"),
        os.into(),
        architecture(cap)?.into(),
    ];
    if config.scope.provider() != Provider::Github {
        labels.remove(0);
    }
    for label in &config.labels {
        if !labels.iter().any(|l| l.eq_ignore_ascii_case(label)) {
            labels.push(label.clone());
        }
    }
    Ok(labels)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Disabled,
    Starting,
    Idle,
    RunningJob,
    Draining,
    Unknown,
    Failed,
}

#[derive(Clone, Debug, Serialize)]
pub struct View {
    pub state: State,
    pub enabled: bool,
    pub mode: Option<Mode>,
    pub provider: Option<Provider>,
    pub name: Option<String>,
    pub message: Option<String>,
}

impl Default for View {
    fn default() -> Self {
        Self {
            state: State::Disabled,
            enabled: false,
            mode: None,
            provider: None,
            name: None,
            message: None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Control {
    Run,
    Drain,
    Force,
}

struct Entry {
    view: View,
    control: Option<watch::Sender<Control>>,
}

#[derive(Clone, Default)]
pub struct Manager {
    entries: Arc<Mutex<HashMap<i64, Entry>>>,
    pub operations: Arc<tokio::sync::Mutex<()>>,
}

impl Manager {
    pub fn view(&self, id: i64) -> View {
        self.entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&id)
            .map(|e| e.view.clone())
            .unwrap_or_default()
    }

    pub fn active(&self, id: i64) -> bool {
        self.entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&id)
            .is_some_and(|e| e.control.is_some())
    }

    pub fn clear(&self, id: i64) {
        self.entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&id);
    }

    fn change(&self, id: i64, state: State, message: Option<String>, name: Option<String>) {
        if let Some(entry) = self
            .entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get_mut(&id)
        {
            // Do not overwrite a concurrent drain request with the last poll.
            if entry
                .control
                .as_ref()
                .is_some_and(|tx| *tx.borrow() != Control::Run)
            {
                entry.view.state = State::Draining;
            } else {
                entry.view.state = state;
            }
            if message.is_some() || entry.view.state != State::Draining {
                entry.view.message = message;
            }
            if name.is_some()
                || (state == State::Idle && entry.view.provider == Some(Provider::Forgejo))
            {
                entry.view.name = name;
            }
        }
    }

    pub fn stop(&self, id: i64, force: bool) -> View {
        let mut entries = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        let Some(entry) = entries.get_mut(&id) else {
            return View::default();
        };
        if let Some(tx) = &entry.control {
            tx.send_replace(if force {
                Control::Force
            } else {
                Control::Drain
            });
            entry.view.state = State::Draining;
            entry.view.enabled = false;
            entry.view.message = Some(if entry.view.provider == Some(Provider::Forgejo) { "Stopping queue dispatch and letting the allocated job finish." } else if matches!(entry.view.provider, Some(Provider::Gitlab | Provider::Gitea)) { "Pausing the current runner and letting an accepted job finish." } else { "No additional runner will be registered. The current JIT slot may complete one last job." }.into());
        }
        entry.view.clone()
    }

    pub fn any_active(&self) -> bool {
        self.entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .any(|entry| entry.control.is_some())
    }
    pub fn start(
        &self,
        access: Access,
        machine: Machine,
        config: Config,
        token: String,
    ) -> Result<View> {
        self.start_credential(access, machine, config, Credential::Manual(token))
    }
    pub async fn start_application(
        &self,
        access: Access,
        machine: Machine,
        config: Config,
        integrations: Arc<Integrations>,
    ) -> Result<View> {
        let credential = integrations.credential(config.scope.clone()).await?;
        self.start_credential(access, machine, config, credential)
    }
    fn start_credential(
        &self,
        access: Access,
        machine: Machine,
        config: Config,
        token: Credential,
    ) -> Result<View> {
        config.validate()?;
        let provider = config.scope.provider();
        let registry = Registry::new(config.scope.clone(), token)?;
        let mut entries = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        if entries
            .get(&machine.id)
            .is_some_and(|e| e.control.is_some())
        {
            return Err("A CI runner is already active or draining on this machine.".into());
        }
        if entries.values().filter(|e| e.control.is_some()).count() >= MAX_ACTIVE {
            return Err("The gateway CI runner limit has been reached.".into());
        }
        let (tx, rx) = watch::channel(Control::Run);
        let view = View {
            state: State::Starting,
            enabled: true,
            mode: Some(config.mode),
            provider: Some(provider),
            name: None,
            message: Some("Verifying the private CI scope and preparing the runner.".into()),
        };
        entries.insert(
            machine.id,
            Entry {
                view: view.clone(),
                control: Some(tx),
            },
        );
        let manager = self.clone();
        tokio::spawn(async move {
            let result = manager.run(access, &machine, config, registry, rx).await;
            if let Some(entry) = manager
                .entries
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .get_mut(&machine.id)
            {
                entry.control = None;
                entry.view.enabled = false;
                entry.view.name = None;
                entry.view.state = if result.is_ok() {
                    State::Disabled
                } else {
                    State::Failed
                };
                entry.view.message = result.err();
            }
        });
        Ok(view)
    }

    async fn run(
        &self,
        access: Access,
        machine: &Machine,
        config: Config,
        registry: Registry,
        mut control: watch::Receiver<Control>,
    ) -> Result<()> {
        if let Registry::Forgejo(forgejo) = registry {
            return self
                .run_forgejo(access, machine, config, forgejo, control)
                .await;
        }
        if let Registry::Gitea(gitea) = registry {
            return self
                .run_gitea(access, machine, config, gitea, control)
                .await;
        }
        registry.verify_scope().await?;
        if *control.borrow() != Control::Run {
            return Ok(());
        }
        let cap = access
            .detect(machine)
            .await
            .map_err(|_| "Could not detect the machine over verified SSH.")?
            .capabilities;
        validate_target(&config, &cap)?;
        let labels = labels(&config, &cap, machine.id)?;
        let session = access
            .session(machine)
            .await
            .map_err(|_| "Could not open the verified SSH session.")?;
        let local_name = format!("lan-c0d3r-ci-{}", machine.id);
        let result = async {
            let launcher = Launcher::prepare(&session, &config, &cap).await?;
            while *control.borrow() == Control::Run {
                // Recheck the scope before every JIT allocation: a repository or group may have become public.
                registry.verify_scope().await?;
                if *control.borrow() != Control::Run { break; }
                let mut nonce = [0u8; 8];
                getrandom::fill(&mut nonce).map_err(|_| "Could not generate runner identity.")?;
                let suffix: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
                let name = format!("lan-c0d3r-{}-{suffix}", machine.id);
                self.change(machine.id, State::Starting, None, Some(name.clone()));
                let jit = registry.create(&name, &labels).await?;
                let id = jit.runner.id;
                if *control.borrow() != Control::Run { registry.remove(id).await?; break; }
                let command = match launcher.command(&local_name, &name) { Ok(c) => c, Err(e) => { let _ = registry.remove(id).await; return Err(e); } };
                let mut input = jit.encoded_jit_config.into_bytes(); input.push(b'\n');
                let started = Instant::now();
                let mut forced = false;
                let mut force_attempted = false;
                let mut paused = false;
                let mut interval = tokio::time::interval(Duration::from_secs(10));
                interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                let result = {
                    let runner = session.exec(&command, Some(&input), RUN_TIMEOUT);
                    tokio::pin!(runner);
                    loop {
                        let requested = *control.borrow_and_update();
                        if requested == Control::Drain && !paused {
                            paused = registry.pause(id).await.is_ok();
                            if !paused { self.change(machine.id, State::Draining, Some("The provider could not pause the slot; it may still accept one final job.".into()), None); }
                        }
                        if requested == Control::Force && !force_attempted {
                            force_attempted = true;
                            // Explicit force revokes the exact JIT registration, then stops the owned container.
                            if registry.remove(id).await.is_ok() { forced = true; break Ok(None); }
                            self.change(machine.id, State::Draining, Some("The provider could not revoke the runner; waiting for its current slot to exit.".into()), None);
                        }
                        tokio::select! {
                            result = &mut runner => break result.map(Some).map_err(|_| "Runner SSH connection ended or timed out.".to_string()),
                            change = control.changed() => { if change.is_ok() { force_attempted = false; } },
                            remote = async { interval.tick().await; registry.status(id).await } => {
                                match remote {
                                    Ok(Some(r)) if r.busy => self.change(machine.id, State::RunningJob, None, None),
                                    Ok(Some(r)) if r.status == "online" => self.change(machine.id, State::Idle, None, None),
                                    Ok(Some(_)) => self.change(machine.id, State::Starting, None, None),
                                    Ok(None) => self.change(machine.id, State::Starting, Some("The ephemeral slot is finishing.".into()), None),
                                    Err(_) => self.change(machine.id, State::Unknown, Some("CI provider status is unavailable.".into()), None),
                                }
                            }
                        }
                    }
                };
                input.fill(0);
                // Once the command has ended, this slot must no longer accept jobs.
                let removed = registry.remove(id).await;
                if forced { launcher.force_stop(&session, &local_name, &name).await?; return removed; }
                removed?;
                let output = result?.ok_or("Runner did not report an exit status.")?;
                if output.status != Some(0) {
                    return Err("The runner exited unsuccessfully. Check its official logs on the target machine.".into());
                }
                if *control.borrow() != Control::Run { break; }
                if started.elapsed() < Duration::from_secs(3) { return Err("The runner exited before a normal job could complete. Check the template or runtime.".into()); }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            Ok(())
        }.await;
        session.close().await;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Config {
        Config {
            scope: Scope::Repository {
                owner: "owner".into(),
                repository: "project".into(),
            },
            mode: Mode::Container,
            labels: vec!["build".into(), "BUILD".into()],
            docker_context: Some("default".into()),
        }
    }

    #[test]
    fn forgejo_native_is_linux_only_and_container_requires_local_runtime() {
        let mut c = config();
        c.scope = Scope::ForgejoRepository {
            instance: "https://git.example.test".into(),
            owner: "owner".into(),
            repository: "private".into(),
        };
        c.mode = Mode::Native;
        assert!(c.validate().is_ok());
        let linux = Capabilities {
            arch: "x86_64".into(),
            os: "linux".into(),
            ..Capabilities::default()
        };
        assert!(validate_target(&c, &linux).is_ok());
        let mac = Capabilities {
            os: "macos".into(),
            ..linux.clone()
        };
        assert!(validate_target(&c, &mac).is_err());
        let win = Capabilities {
            os: "windows".into(),
            ..linux.clone()
        };
        assert!(validate_target(&c, &win).is_err());
        c.mode = Mode::Container;
        assert!(validate_target(&c, &linux).is_err());
        assert!(validate_target(&c, &win).is_err());
        assert!(
            !labels(&c, &linux, 7)
                .unwrap()
                .contains(&"self-hosted".into())
        );
    }

    #[test]
    fn gitlab_scope_and_tags_are_provider_specific() {
        let mut c = config();
        c.scope = Scope::GitlabProject { project_id: 0 };
        assert!(c.validate().is_err());
        c.scope = Scope::GitlabProject { project_id: 12 };
        assert!(c.validate().is_ok());
        let cap = Capabilities {
            arch: "arm64".into(),
            os: "macos".into(),
            ..Capabilities::default()
        };
        assert_eq!(
            labels(&c, &cap, 2).unwrap(),
            ["lan-c0d3r", "lan-c0d3r-2", "Linux", "ARM64", "build"]
        );
        let admin = Capabilities { admin: true, ..cap };
        assert!(validate_target(&c, &admin).is_err());
    }

    #[test]
    fn scope_and_label_validation() {
        let mut c = config();
        assert!(c.validate().is_ok());
        c.scope = Scope::Repository {
            owner: "../../../secret".into(),
            repository: "x".into(),
        };
        assert!(c.validate().is_err());
        c = config();
        c.labels.push("x; rm -rf /".into());
        assert!(c.validate().is_err());
        c = config();
        c.docker_context = Some("ssh://untrusted".into());
        assert!(c.validate().is_err());
        assert_eq!(
            Scope::Organization {
                owner: "org".into(),
                runner_group_id: 7
            }
            .prefix()
            .unwrap(),
            "/orgs/org"
        );
    }

    #[test]
    fn runtime_isolated_and_secret_is_not_a_command_argument() {
        let launcher = Launcher::Container {
            docker: "/usr/bin/docker".into(),
            context: "default".into(),
            image: "sha256:test".into(),
        };
        let cmd = launcher.command("lan-c0d3r-ci-1", "lan-c0d3r-1-a").unwrap();
        assert!(cmd.as_str().contains("--cap-drop=ALL"));
        assert!(cmd.as_str().contains("no-new-privileges"));
        assert!(cmd.as_str().contains("--pull=never"));
        assert!(!cmd.as_str().contains("docker.sock"));
        assert!(!cmd.as_str().contains("--privileged"));
        assert!(!cmd.as_str().contains(" -v "));
        assert!(
            cmd.as_str()
                .contains("read -r ACTIONS_RUNNER_INPUT_JITCONFIG")
        );
        assert!(
            Launcher::Windows
                .command("test-local", "test")
                .unwrap()
                .as_str()
                .len()
                < 8000
        );
    }

    #[test]
    fn ci_identity_follows_execution_platform() {
        let c = config();
        let cap = Capabilities {
            arch: "arm64".into(),
            os: "macos".into(),
            ..Capabilities::default()
        };
        assert_eq!(
            labels(&c, &cap, 2).unwrap(),
            [
                "self-hosted",
                "lan-c0d3r",
                "lan-c0d3r-2",
                "Linux",
                "ARM64",
                "build"
            ]
        );
        let mut native = c.clone();
        native.mode = Mode::Native;
        assert!(labels(&native, &cap, 2).unwrap().contains(&"macOS".into()));
        let admin = Capabilities { admin: true, ..cap };
        assert!(validate_target(&native, &admin).is_err());
    }

    #[tokio::test]
    async fn private_scope_jit_status_and_removal_use_only_expected_api_paths() {
        use axum::{
            Json, Router,
            extract::State as AxumState,
            http::{HeaderMap, StatusCode},
            routing::get,
        };
        use std::sync::atomic::{AtomicBool, Ordering};
        let public = Arc::new(AtomicBool::new(true));
        let app = Router::new()
            .route("/repos/owner/project", get(|AxumState(public): AxumState<Arc<AtomicBool>>| async move { Json(json!({"private": !public.load(Ordering::SeqCst)})) }))
            .route("/repos/owner/project/actions/runners/generate-jitconfig", axum::routing::post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                assert_eq!(headers["authorization"], "Bearer fake_test_token_only");
                assert_eq!(body["runner_group_id"], 1);
                assert_eq!(body["labels"], json!(["lan-c0d3r"]));
                assert_eq!(body["name"], "test-runner");
                (StatusCode::CREATED, Json(json!({"runner":{"id":42,"status":"offline","busy":false},"encoded_jit_config":"YWJjZA=="})))
            }))
            .route("/repos/owner/project/actions/runners/42", get(|| async { Json(json!({"id":42,"status":"online","busy":true})) }).delete(|| async { StatusCode::NO_CONTENT }))
            .with_state(public.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut github = Github::new(config().scope, "fake_test_token_only".into()).unwrap();
        github.api_base = base;
        github.client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        assert!(github.verify_scope().await.unwrap_err().contains("private"));
        public.store(false, Ordering::SeqCst);
        github.verify_scope().await.unwrap();
        let jit = github
            .create("test-runner", &["lan-c0d3r".into()])
            .await
            .unwrap();
        assert_eq!(jit.runner.id, 42);
        assert!(github.status(42).await.unwrap().unwrap().busy);
        github.remove(42).await.unwrap();
        server.abort();
    }

    #[test]
    fn stop_requests_drain_without_dropping_the_active_slot() {
        let manager = Manager::default();
        let (sender, receiver) = watch::channel(Control::Run);
        manager.entries.lock().unwrap().insert(
            1,
            Entry {
                view: View {
                    enabled: true,
                    state: State::RunningJob,
                    ..View::default()
                },
                control: Some(sender),
            },
        );
        assert_eq!(manager.stop(1, false).state, State::Draining);
        assert!(*receiver.borrow() == Control::Drain);
        assert!(manager.active(1));
        manager.change(1, State::Idle, None, None);
        assert_eq!(manager.view(1).state, State::Draining);
        manager.stop(1, true);
        assert!(*receiver.borrow() == Control::Force);
        assert!(manager.active(1));
    }

    #[cfg(unix)]
    #[test]
    fn native_launcher_reads_jit_from_stdin_and_cleans_the_fresh_copy() {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        use std::process::{Command, Stdio};
        if Command::new("id").arg("-u").output().unwrap().stdout == b"0\n" {
            return;
        }
        let mut rand = [0u8; 8];
        getrandom::fill(&mut rand).unwrap();
        let suffix: String = rand.iter().map(|b| format!("{b:02x}")).collect();
        let home = std::env::temp_dir().join(format!("lan-c0d3r-ci-test-{suffix}"));
        let root = home.join(".local/share/lan-c0d3r/ci");
        let template = root.join("github-template");
        std::fs::create_dir_all(&template).unwrap();
        let run = template.join("run.sh");
        std::fs::write(&run, "#!/bin/sh\ntest \"$ACTIONS_RUNNER_INPUT_JITCONFIG\" = YWJjZA== || exit 8\ntest \"$#\" = 0 || exit 9\necho simulated-runner\n").unwrap();
        std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o700)).unwrap();
        let cmd = Launcher::Posix.command("local", "runner").unwrap();
        let mut child = Command::new("/bin/sh")
            .arg("-c")
            .arg(cmd.as_str())
            .env("HOME", &home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"YWJjZA==\n")
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, b"simulated-runner\n");
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
        std::fs::remove_dir_all(&home).unwrap();
    }
}
