//! GitLab.com project runners. Never send the management credential to SSH.
use super::{API_TIMEOUT, Config, Jit, MAX_API_BODY, Mode, RemoteRunner, Result, sh};
use crate::{detect::Capabilities, remote::RemoteCommand, ssh::Session};
use serde_json::{Value, json};
use std::time::Duration;

pub(super) struct Gitlab {
    client: reqwest::Client,
    base: String,
    project: u64,
    token: String,
}

impl Gitlab {
    pub(super) fn new(project: u64, token: String) -> Result<Self> {
        if project == 0
            || token.len() < 12
            || token.len() > 512
            || !token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err("Enter a GitLab project ID and scoped access token.".into());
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
            .map_err(|_| "Could not initialize the GitLab API client.")?;
        Ok(Self {
            client,
            base: "https://gitlab.com/api/v4".into(),
            project,
            token,
        })
    }

    async fn request(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Option<Value>> {
        let mut credential = reqwest::header::HeaderValue::from_str(&self.token)
            .map_err(|_| "Invalid GitLab access token.")?;
        credential.set_sensitive(true);
        let mut req = self
            .client
            .request(method, format!("{}{path}", self.base))
            .header("PRIVATE-TOKEN", credential);
        if let Some(body) = body {
            req = req
                .header("Content-Type", "application/json")
                .body(body.to_string());
        }
        let mut response = req
            .send()
            .await
            .map_err(|_| "Could not reach the GitLab API.")?;
        let status = response.status();
        if status.as_u16() == 404 {
            return Ok(None);
        }
        if !status.is_success() {
            return Err(format!(
                "GitLab runner API returned HTTP {}. Check the project and token permissions.",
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
            .map_err(|_| "GitLab returned an incomplete response.")?
        {
            if chunk.len() > MAX_API_BODY - bytes.len() {
                return Err("GitLab runner response exceeds the size limit.".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| "GitLab returned an invalid response.".into())
    }

    pub(super) async fn verify_scope(&self) -> Result<()> {
        let info = self
            .request(
                reqwest::Method::GET,
                &format!("/projects/{}", self.project),
                None,
            )
            .await?
            .ok_or("GitLab project not found.")?;
        if info.get("id").and_then(Value::as_u64) != Some(self.project)
            || info.get("visibility").and_then(Value::as_str) != Some("private")
        {
            return Err("Only private GitLab projects are supported.".into());
        }
        Ok(())
    }

    pub(super) async fn create(&self, name: &str, tags: &[String]) -> Result<Jit> {
        let value = self.request(reqwest::Method::POST, "/user/runners", Some(json!({
            "runner_type": "project_type", "project_id": self.project, "description": name,
            "locked": true, "run_untagged": false, "access_level": "ref_protected", "tag_list": tags.join(","),
            "maximum_timeout": 3600
        }))).await?.ok_or("GitLab runner target not found.")?;
        let id = value
            .get("id")
            .and_then(Value::as_u64)
            .filter(|id| *id != 0)
            .ok_or("GitLab returned an invalid runner ID.")?;
        let token = value
            .get("token")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !token.starts_with("glrt-")
            || token.len() < 12
            || token.len() > 512
            || !token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            self.remove(id).await?;
            return Err("GitLab returned an invalid runner authentication token.".into());
        }
        Ok(Jit {
            runner: RemoteRunner {
                id,
                status: "offline".into(),
                busy: false,
            },
            encoded_jit_config: token.into(),
        })
    }

    pub(super) async fn status(&self, id: u64) -> Result<Option<RemoteRunner>> {
        let Some(value) = self
            .request(reqwest::Method::GET, &format!("/runners/{id}"), None)
            .await?
        else {
            return Ok(None);
        };
        if value.get("id").and_then(Value::as_u64) != Some(id) {
            return Err("GitLab returned a different runner ID.".into());
        }
        let status = value
            .get("status")
            .and_then(Value::as_str)
            .ok_or("Invalid GitLab runner status.")?;
        let execution = value
            .get("job_execution_status")
            .and_then(Value::as_str)
            .ok_or("GitLab did not report job execution status.")?;
        let busy = match execution {
            "active" | "running" => true,
            "idle" => false,
            _ => return Err("Unknown GitLab runner job execution status.".into()),
        };
        Ok(Some(RemoteRunner {
            id,
            status: status.into(),
            busy,
        }))
    }

    pub(super) async fn pause(&self, id: u64) -> Result<()> {
        let response = self
            .request(
                reqwest::Method::PUT,
                &format!("/runners/{id}"),
                Some(json!({"paused":true})),
            )
            .await?;
        if let Some(value) = response
            && value.get("paused").and_then(Value::as_bool) != Some(true)
        {
            return Err("GitLab did not confirm the runner was paused.".into());
        }
        Ok(())
    }

    pub(super) async fn remove(&self, id: u64) -> Result<()> {
        self.request(reqwest::Method::DELETE, &format!("/runners/{id}"), None)
            .await?;
        Ok(())
    }
}

// A manually prepared official runner binary is used as the job manager. The
// Docker executor talks to the selected local daemon, but neither jobs nor
// services receive the daemon socket, host mounts or privileged mode. The
// slot's short-lived configuration is private, not part of argv or environment.
const CHECK: &str = r#"set -eu; test "$(id -u)" != 0; root="$HOME/.local/share/lan-c0d3r/ci"; for p in "$HOME/.local" "$HOME/.local/share" "$HOME/.local/share/lan-c0d3r" "$root" "$root/gitlab-template"; do test -d "$p" && test ! -L "$p"; done; bin="$root/gitlab-template/gitlab-runner"; test -f "$bin" && test -x "$bin" && test ! -L "$bin"; help=$("$bin" run-single --help); for opt in --config --runner --max-builds --wait-timeout; do printf '%s\n' "$help" | grep -q -- "$opt"; done; if [ "$1" = docker ]; then host=$("$2" context inspect "$3" --format '{{.Endpoints.docker.Host}}'); case "$host" in unix:///*) ;; *) exit 21;; esac; "$2" --context "$3" info --format '{{.OSType}}/{{.Architecture}}'; fi"#;
const LAUNCH: &str = r#"set -eu; umask 077; test "$(id -u)" != 0; root="$HOME/.local/share/lan-c0d3r/ci"; for p in "$HOME/.local" "$HOME/.local/share" "$HOME/.local/share/lan-c0d3r" "$root" "$root/gitlab-template"; do test -d "$p" && test ! -L "$p"; done; bin="$root/gitlab-template/gitlab-runner"; test -f "$bin" && test -x "$bin" && test ! -L "$bin"; lock="$root/gitlab-active"; mkdir "$lock"; work=; trap 'test -z "$work" || rm -rf -- "$work"; rmdir "$lock"' EXIT; work=$(mktemp -d "$root/gitlab-run.XXXXXXXX"); cd "$work"; IFS= read -r token; case "$token" in glrt-*) ;; *) exit 2;; esac; case "$token" in *[!a-zA-Z0-9_-]*) exit 2;; esac; printf 'concurrent = 1\n[[runners]]\n  name = "lan-c0d3r"\n  url = "https://gitlab.com"\n  token = "%s"\n  executor = "%s"\n' "$token" "$1" > config.toml; unset token; if [ "$1" = docker ]; then host=$("$2" context inspect "$3" --format '{{.Endpoints.docker.Host}}'); case "$host" in unix:///*) ;; *) exit 21;; esac; case "$host" in *[!a-zA-Z0-9_./:@-]*) exit 21;; esac; printf '  [runners.docker]\n    host = "%s"\n    image = "alpine:3.22"\n    privileged = false\n    services_privileged = false\n    disable_cache = true\n    volumes = []\n    security_opt = ["no-new-privileges"]\n' "$host" >> config.toml; else printf '  shell = "bash"\n' >> config.toml; fi; "$bin" run-single --config "$work/config.toml" --runner lan-c0d3r --max-builds 1 --wait-timeout 60"#;
const GITLAB_WINDOWS_CHECK: &str = r#"$ErrorActionPreference='Stop'; $p=New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent()); if($p.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)){exit 2}; $root=Join-Path $env:LOCALAPPDATA 'lan-c0d3r\ci'; $src=Join-Path $root 'gitlab-template'; foreach($path in @((Join-Path $env:LOCALAPPDATA 'lan-c0d3r'),$root,$src)){ $item=Get-Item -LiteralPath $path -Force; if(!$item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)){exit 3} }; $bin=Get-Item -LiteralPath (Join-Path $src 'gitlab-runner.exe') -Force; if($bin.PSIsContainer -or ($bin.Attributes -band [IO.FileAttributes]::ReparsePoint)){exit 4}; $help=& $bin.FullName run-single --help; foreach($opt in @('--config','--runner','--max-builds','--wait-timeout')){if(!($help | Select-String -SimpleMatch -Quiet -Pattern $opt)){exit 5}}"#;
const GITLAB_WINDOWS_LAUNCH: &str = r#"$ErrorActionPreference='Stop'; $p=New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent()); if($p.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)){exit 2}; $root=Join-Path $env:LOCALAPPDATA 'lan-c0d3r\ci'; $src=Join-Path $root 'gitlab-template'; foreach($path in @((Join-Path $env:LOCALAPPDATA 'lan-c0d3r'),$root,$src)){ $item=Get-Item -LiteralPath $path -Force; if(!$item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)){exit 3} }; $bin=Get-Item -LiteralPath (Join-Path $src 'gitlab-runner.exe') -Force; if($bin.PSIsContainer -or ($bin.Attributes -band [IO.FileAttributes]::ReparsePoint)){exit 4}; $lock=Join-Path $root 'gitlab-active'; New-Item -ItemType Directory -Path $lock | Out-Null; $work=Join-Path $root ('gitlab-run.'+[Guid]::NewGuid().ToString('N')); New-Item -ItemType Directory -Path $work | Out-Null; function Remove-Tree($path){ $item=Get-Item -LiteralPath $path -Force; if($item.Attributes -band [IO.FileAttributes]::ReparsePoint){throw 'Reparse point in runner workspace'}; if($item.PSIsContainer){foreach($child in (Get-ChildItem -LiteralPath $path -Force)){Remove-Tree $child.FullName}}; Remove-Item -LiteralPath $path -Force }; $status=1; try { Set-Location -LiteralPath $work; $token=[Console]::In.ReadLine(); if($token -cnotmatch '^glrt-[a-zA-Z0-9_-]+$'){throw 'Invalid runner credential'}; $cfg=Join-Path $work 'config.toml'; $lines=@('concurrent = 1','[[runners]]','  name = "lan-c0d3r"','  url = "https://gitlab.com"',('  token = "'+$token+'"'),'  executor = "shell"','  shell = "powershell"'); [IO.File]::WriteAllLines($cfg,$lines,(New-Object Text.UTF8Encoding($false))); $token=$null; $lines=$null; & $bin.FullName run-single --config $cfg --runner lan-c0d3r --max-builds 1 --wait-timeout 60; $status=$LASTEXITCODE } finally { Set-Location -LiteralPath $root; Remove-Tree $work; Remove-Item -LiteralPath $lock -Force }; exit $status"#;

#[derive(Clone, Debug)]
pub(super) enum Launcher {
    Posix {
        docker: String,
        context: String,
        executor: &'static str,
    },
    Windows,
}

impl Launcher {
    pub(super) async fn prepare(
        session: &Session,
        config: &Config,
        cap: &Capabilities,
    ) -> Result<Self> {
        // Unlike the GitHub container launcher, the GitLab manager itself runs
        // natively. Require a dedicated unprivileged user in either mode.
        if cap.admin || cap.user.as_deref() == Some("root") {
            return Err("GitLab requires a dedicated, non-administrator SSH account.".into());
        }
        let launcher = if cap.os == "windows" {
            Self::Windows
        } else if config.mode == Mode::Container {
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
            Self::Posix {
                docker,
                context: config
                    .docker_context
                    .clone()
                    .ok_or("No Docker context selected.")?,
                executor: "docker",
            }
        } else {
            Self::Posix {
                docker: String::new(),
                context: String::new(),
                executor: "shell",
            }
        };
        let cmd = match &launcher {
            Self::Posix {
                docker,
                context,
                executor,
            } => sh(CHECK, &[executor, docker, context])?,
            Self::Windows => RemoteCommand::windows_powershell(GITLAB_WINDOWS_CHECK),
        };
        let output = session
            .exec(&cmd, None, Duration::from_secs(30))
            .await
            .map_err(|_| "Could not verify the GitLab Runner through SSH.")?;
        if output.status != Some(0) {
            return Err(
                "Prepare the official GitLab Runner binary and local Docker context as documented."
                    .into(),
            );
        }
        if config.mode == Mode::Container {
            let platform = std::str::from_utf8(&output.stdout)
                .map_err(|_| "Invalid Docker platform.")?
                .trim();
            let valid = match super::architecture(cap)? {
                "X64" => matches!(platform, "linux/x86_64" | "linux/amd64"),
                _ => matches!(platform, "linux/aarch64" | "linux/arm64"),
            };
            if !valid {
                return Err(
                    "The Docker daemon platform does not match the detected machine.".into(),
                );
            }
        }
        Ok(launcher)
    }

    pub(super) fn command(&self) -> Result<RemoteCommand> {
        match self {
            Self::Posix {
                docker,
                context,
                executor,
            } => sh(LAUNCH, &[executor, docker, context]),
            Self::Windows => Ok(RemoteCommand::windows_powershell(GITLAB_WINDOWS_LAUNCH)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Json, Router,
        extract::State,
        http::{HeaderMap, StatusCode},
        routing::{get, post},
    };
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    #[tokio::test]
    async fn private_project_only_and_exact_runner_lifecycle() {
        let private = Arc::new(AtomicBool::new(false));
        let app = Router::new()
            .route("/projects/12", get(|State(private): State<Arc<AtomicBool>>| async move { Json(json!({"id":12,"visibility":if private.load(Ordering::SeqCst) { "private" } else { "public" }})) }))
            .route("/user/runners", post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                assert_eq!(headers["private-token"], "fake_management_token");
                assert_eq!(body, json!({"runner_type":"project_type","project_id":12,"description":"test-runner","locked":true,"run_untagged":false,"access_level":"ref_protected","tag_list":"lan-c0d3r,build","maximum_timeout":3600}));
                (StatusCode::CREATED, Json(json!({"id":42,"token":"glrt-fake_runner_token"})))
            }))
            .route("/runners/42", get(|| async { Json(json!({"id":42,"status":"online","job_execution_status":"active"})) })
                .put(|Json(body): Json<Value>| async move { assert_eq!(body, json!({"paused":true})); Json(json!({"id":42,"paused":true})) })
                .delete(|| async { StatusCode::NO_CONTENT }))
            .with_state(private.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut registry = Gitlab::new(12, "fake_management_token".into()).unwrap();
        registry.base = base;
        registry.client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        assert!(
            registry
                .verify_scope()
                .await
                .unwrap_err()
                .contains("private")
        );
        private.store(true, Ordering::SeqCst);
        registry.verify_scope().await.unwrap();
        let slot = registry
            .create("test-runner", &["lan-c0d3r".into(), "build".into()])
            .await
            .unwrap();
        assert_eq!(slot.runner.id, 42);
        assert_eq!(slot.encoded_jit_config, "glrt-fake_runner_token");
        assert!(registry.status(42).await.unwrap().unwrap().busy);
        registry.pause(42).await.unwrap();
        registry.remove(42).await.unwrap();
        assert!(Gitlab::new(0, "fake_management_token".into()).is_err());
        assert!(Gitlab::new(12, "bad token\nheader".into()).is_err());
        server.abort();
    }

    #[cfg(unix)]
    #[test]
    fn slot_uses_private_config_and_safe_docker_executor() {
        use std::{
            io::Write,
            os::unix::fs::PermissionsExt,
            process::{Command, Stdio},
        };
        if Command::new("id").arg("-u").output().unwrap().stdout == b"0\n" {
            return;
        }
        let mut rand = [0u8; 8];
        getrandom::fill(&mut rand).unwrap();
        let suffix: String = rand.iter().map(|b| format!("{b:02x}")).collect();
        let home = std::env::temp_dir().join(format!("lan-c0d3r-gitlab-{suffix}"));
        let root = home.join(".local/share/lan-c0d3r/ci");
        let template = root.join("gitlab-template");
        std::fs::create_dir_all(&template).unwrap();
        let bin = template.join("gitlab-runner");
        std::fs::write(&bin, r#"#!/bin/sh
set -eu
[ "$1" = run-single ] && [ "$2" = --config ] && [ "$4" = --runner ] && [ "$5" = lan-c0d3r ] && [ "$6 $7 $8 $9" = '--max-builds 1 --wait-timeout 60' ]
[ "$(stat -c '%a' "$3" 2>/dev/null || stat -f '%Lp' "$3")" = 600 ]
grep -q '^  token = "glrt-fake_runner_token"$' "$3"
grep -q '^  executor = "docker"$' "$3"
grep -q '^    host = "unix:///tmp/test.sock"$' "$3"
grep -q '^    privileged = false$' "$3"
grep -q '^    services_privileged = false$' "$3"
grep -q '^    volumes = \[\]$' "$3"
grep -q '^    security_opt = \["no-new-privileges"\]$' "$3"
[ -z "${token:-}" ]
echo 'slot-ok'
"#).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
        let docker = home.join("docker");
        std::fs::write(&docker, "#!/bin/sh\necho unix:///tmp/test.sock\n").unwrap();
        std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o700)).unwrap();
        let cmd = Launcher::Posix {
            docker: docker.to_str().unwrap().into(),
            context: "local".into(),
            executor: "docker",
        }
        .command()
        .unwrap();
        assert!(!cmd.as_str().contains("glrt-fake_runner_token"));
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
            .write_all(b"glrt-fake_runner_token\n")
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, b"slot-ok\n");
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn windows_runner_command_fits_and_never_contains_token() {
        let cmd = Launcher::Windows.command().unwrap();
        assert!(cmd.as_str().len() < 8000);
        assert!(!cmd.as_str().contains("glrt-fake_runner_token"));
    }
}
