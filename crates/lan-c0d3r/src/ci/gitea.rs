//! Repository-scoped Gitea Actions runners. The authenticated operator supplies
//! one HTTPS instance origin. No provider-returned URLs are ever followed.
use super::{
    API_TIMEOUT, Config, Control, Credential, MAX_API_BODY, Manager, Mode, RUN_TIMEOUT, Result,
    State, architecture, labels, sh, validate_target,
};
use crate::{
    access::Access, detect::Capabilities, machines::Machine, remote::RemoteCommand, ssh::Session,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    net::{IpAddr, SocketAddr},
    time::{Duration, Instant},
};
use tokio::sync::watch;

pub(super) fn origin(raw: &str) -> Result<reqwest::Url> {
    if raw.len() > 256
        || raw
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err("Enter a valid HTTPS CI instance origin.".into());
    }
    let url = reqwest::Url::parse(raw).map_err(|_| "Enter a valid HTTPS CI instance origin.")?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(
            "Use the HTTPS instance origin only (no credentials, path, query or fragment).".into(),
        );
    }
    let host = url
        .host_str()
        .ok_or("Missing CI instance host.")?
        .trim_matches(['[', ']']);
    if host.eq_ignore_ascii_case("localhost")
        || host
            .to_ascii_lowercase()
            .trim_end_matches('.')
            .ends_with(".localhost")
        || host.parse::<IpAddr>().is_ok_and(|ip| !allowed_ip(ip))
    {
        return Err(
            "Loopback, link-local and special-purpose CI instance addresses are not allowed."
                .into(),
        );
    }
    Ok(url)
}

fn allowed_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            !v.is_loopback()
                && !v.is_link_local()
                && !v.is_unspecified()
                && !v.is_multicast()
                && !v.is_broadcast()
                && v.octets()[0] != 0
                && v.octets()[0] < 224
                && v.octets() != [100, 100, 100, 200]
        }
        IpAddr::V6(v) => {
            if let Some(mapped) = v.to_ipv4_mapped() {
                return allowed_ip(IpAddr::V4(mapped));
            }
            !v.is_loopback()
                && !v.is_unspecified()
                && !v.is_multicast()
                && !v.is_unicast_link_local()
                && v.segments()[0] != 0
                && v != "fd00:ec2::254"
                    .parse::<std::net::Ipv6Addr>()
                    .expect("literal address")
        }
    }
}

pub(super) struct Gitea {
    origin: reqwest::Url,
    prefix: String,
    token: Credential,
}

pub(super) struct Api {
    client: reqwest::Client,
    pub(super) base: String,
    prefix: String,
    token: Credential,
}

#[derive(Deserialize)]
struct Slot {
    id: u64,
    name: String,
    status: String,
    busy: bool,
    ephemeral: bool,
    disabled: bool,
}

impl Gitea {
    pub(super) fn new(instance: &str, owner: &str, repo: &str, token: Credential) -> Result<Self> {
        let origin = origin(instance)?;
        if !super::identifier(owner, 100)
            || !super::identifier(repo, 100)
            || !token.valid_manual(true)
        {
            return Err("Enter a private owner/repository and repository management token.".into());
        }
        Ok(Self {
            origin,
            prefix: format!("/api/v1/repos/{owner}/{repo}"),
            token,
        })
    }

    pub(super) async fn connect(&self) -> Result<Api> {
        let client = pinned_client(&self.origin).await?;
        Ok(Api {
            client,
            base: self.origin.as_str().trim_end_matches('/').into(),
            prefix: self.prefix.clone(),
            token: self.token.clone(),
        })
    }
}

pub(super) async fn pinned_client(origin: &reqwest::Url) -> Result<reqwest::Client> {
    let host = origin
        .host_str()
        .ok_or("Missing CI instance host.")?
        .trim_matches(['[', ']']);
    let port = origin
        .port_or_known_default()
        .ok_or("Missing CI instance port.")?;
    // Resolve once; pin DNS for this activation and never follow redirects.
    // Explicit private LAN addresses are supported; special/metadata ranges are not.
    let addresses: Vec<SocketAddr> =
        tokio::time::timeout(API_TIMEOUT, tokio::net::lookup_host((host, port)))
            .await
            .map_err(|_| "CI instance DNS timed out.")?
            .map_err(|_| "Could not resolve CI instance host.")?
            .collect();
    if addresses.is_empty() || addresses.iter().any(|a| !allowed_ip(a.ip())) {
        return Err("CI instance host resolved to a prohibited address.".into());
    }
    crate::tunnel::https::install_crypto_provider();
    let client = reqwest::Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .resolve_to_addrs(host, &addresses)
        .connect_timeout(Duration::from_secs(5))
        .timeout(API_TIMEOUT)
        .user_agent(concat!("lan-c0d3r/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|_| "Could not initialize the CI instance API client.")?;
    Ok(client)
}

impl Api {
    #[cfg(test)]
    pub(super) fn test_client(base: String, prefix: &str, token: &str) -> Self {
        Self {
            client: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap(),
            base,
            prefix: prefix.into(),
            token: token.into(),
        }
    }
    pub(super) async fn request(
        &self,
        method: reqwest::Method,
        suffix: &str,
        body: Option<Value>,
    ) -> Result<Option<Value>> {
        let value = self.token.value().await?;
        let scheme = if self.token.application() {
            "Bearer"
        } else {
            "token"
        };
        let mut credential = reqwest::header::HeaderValue::from_str(&format!("{scheme} {value}"))
            .map_err(|_| "Invalid Gitea access token.")?;
        credential.set_sensitive(true);
        let mut req = self
            .client
            .request(method, format!("{}{}{suffix}", self.base, self.prefix))
            .header("Authorization", credential)
            .header("Accept", "application/json");
        if let Some(body) = body {
            req = req
                .header("Content-Type", "application/json")
                .body(body.to_string());
        }
        let mut response = req
            .send()
            .await
            .map_err(|_| "Could not reach the CI instance HTTPS API.")?;
        let status = response.status();
        if status.as_u16() == 404 {
            return Ok(None);
        }
        if !status.is_success() {
            return Err(format!(
                "CI instance API returned HTTP {}. Check the instance, repository and token permissions.",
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
            .map_err(|_| "Gitea returned an incomplete response.")?
        {
            if chunk.len() > MAX_API_BODY - bytes.len() {
                return Err("Gitea response exceeds the size limit.".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| "Gitea returned an invalid response.".into())
    }

    async fn verify_scope(&self) -> Result<()> {
        let info = self
            .request(reqwest::Method::GET, "", None)
            .await?
            .ok_or("Gitea repository not found.")?;
        if info.get("private").and_then(Value::as_bool) != Some(true)
            || info
                .get("permissions")
                .and_then(|v| v.get("admin"))
                .and_then(Value::as_bool)
                != Some(true)
        {
            return Err(
                "Gitea requires a private repository and repository administrator permission."
                    .into(),
            );
        }
        // Check the modern repo-level runner API before requesting a registration token.
        self.list().await?;
        Ok(())
    }

    async fn registration_token(&self) -> Result<String> {
        let value = self
            .request(
                reqwest::Method::POST,
                "/actions/runners/registration-token",
                None,
            )
            .await?
            .ok_or(
                "Gitea repository runner registration API is unavailable (Gitea 1.26+ required).",
            )?;
        let token = value
            .get("token")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if token.len() < 16
            || token.len() > 512
            || !token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err("Gitea returned an invalid repository registration token.".into());
        }
        Ok(token.into())
    }

    async fn list(&self) -> Result<Vec<Slot>> {
        let mut runners = Vec::new();
        for page in 1..=20 {
            let data = self
                .request(
                    reqwest::Method::GET,
                    &format!("/actions/runners?page={page}&limit=50"),
                    None,
                )
                .await?
                .ok_or("Gitea repository runner API is unavailable (Gitea 1.26+ required).")?;
            let total = data
                .get("total_count")
                .and_then(Value::as_u64)
                .ok_or("Invalid Gitea runner count.")?;
            let batch: Vec<Slot> = serde_json::from_value(
                data.get("runners")
                    .cloned()
                    .ok_or("Invalid Gitea runner list.")?,
            )
            .map_err(|_| "Invalid Gitea runner list.")?;
            let empty = batch.is_empty();
            runners.extend(batch);
            if total == runners.len() as u64 {
                return Ok(runners);
            }
            if empty || total < runners.len() as u64 || total > 1000 {
                break;
            }
        }
        Err("Gitea runner list is incomplete; refusing ambiguous runner identity.".into())
    }

    async fn find(&self, name: &str) -> Result<Option<Slot>> {
        let mut found = self.list().await?.into_iter().filter(|r| r.name == name);
        let first = found.next();
        if found.next().is_some() || first.as_ref().is_some_and(|r| r.id == 0) {
            return Err("Ambiguous Gitea runner identity.".into());
        }
        Ok(first)
    }

    async fn status(&self, id: u64, name: &str) -> Result<Option<Slot>> {
        let Some(data) = self
            .request(
                reqwest::Method::GET,
                &format!("/actions/runners/{id}"),
                None,
            )
            .await?
        else {
            return Ok(None);
        };
        let slot: Slot =
            serde_json::from_value(data).map_err(|_| "Invalid Gitea runner status.")?;
        if slot.id != id || slot.name != name {
            return Err("Gitea runner identity changed.".into());
        }
        Ok(Some(slot))
    }

    // Runner busy is based on heartbeat recency, not proof that no task was
    // assigned. Check the actual in-progress job list before declaring idle.
    async fn has_active_job(&self, runner_id: u64) -> Result<bool> {
        let mut seen = 0u64;
        for page in 1..=20 {
            let data = self
                .request(
                    reqwest::Method::GET,
                    &format!("/actions/jobs?status=in_progress&page={page}&limit=25"),
                    None,
                )
                .await?
                .ok_or("Gitea could not verify active jobs.")?;
            let jobs = data
                .get("jobs")
                .and_then(Value::as_array)
                .ok_or("Invalid Gitea job list.")?;
            let total = data
                .get("total_count")
                .and_then(Value::as_u64)
                .ok_or("Invalid Gitea job count.")?;
            for job in jobs {
                let id = job
                    .get("runner_id")
                    .and_then(Value::as_u64)
                    .ok_or("Invalid Gitea job runner ID.")?;
                if id == runner_id {
                    return Ok(true);
                }
            }
            seen += jobs.len() as u64;
            if seen == total {
                return Ok(false);
            }
            if jobs.is_empty() || seen > total || total > 500 {
                break;
            }
        }
        Err("Gitea job list is incomplete; runner activity is unverified.".into())
    }

    async fn pause(&self, id: u64, name: &str) -> Result<()> {
        let Some(data) = self
            .request(
                reqwest::Method::PATCH,
                &format!("/actions/runners/{id}"),
                Some(json!({"disabled":true})),
            )
            .await?
        else {
            return Ok(());
        };
        let slot: Slot =
            serde_json::from_value(data).map_err(|_| "Invalid Gitea pause response.")?;
        if slot.id != id || slot.name != name || !slot.disabled {
            return Err("Gitea did not confirm the runner was disabled.".into());
        }
        Ok(())
    }

    async fn remove(&self, id: u64, name: &str) -> Result<()> {
        if self.status(id, name).await?.is_some() {
            self.request(
                reqwest::Method::DELETE,
                &format!("/actions/runners/{id}"),
                None,
            )
            .await?;
        }
        Ok(())
    }
}

// The current 5.x runner filters unsafe workflow container.options. Pass a
// local daemon through DOCKER_HOST while docker_host: '-' prevents the daemon
// from being mounted into job/service containers. The reusable repo registration
// token file is removed before the runner daemon (and any jobs) starts.
const CHECK: &str = r#"set -eu; test "$(id -u)" != 0; root="$HOME/.local/share/lan-c0d3r/ci"; for p in "$HOME/.local" "$HOME/.local/share" "$HOME/.local/share/lan-c0d3r" "$root" "$root/gitea-template"; do test -d "$p" && test ! -L "$p"; done; bin="$root/gitea-template/gitea-runner"; test -f "$bin" && test -x "$bin" && test ! -L "$bin"; "$bin" --version | grep -Eq '(^|[[:space:]])v?5\.[0-9]+\.[0-9]+([[:space:]]|$)'; help=$("$bin" register --help); for opt in --ephemeral --token-file --no-interactive; do printf '%s\n' "$help" | grep -q -- "$opt"; done; if [ "$1" = docker ]; then host=$("$2" context inspect "$3" --format '{{.Endpoints.docker.Host}}'); case "$host" in unix:///*) ;; *) exit 21;; esac; "$2" --context "$3" info --format '{{.OSType}}/{{.Architecture}}'; fi"#;
const LAUNCH: &str = r#"set -eu; umask 077; test "$(id -u)" != 0; root="$HOME/.local/share/lan-c0d3r/ci"; for p in "$HOME/.local" "$HOME/.local/share" "$HOME/.local/share/lan-c0d3r" "$root" "$root/gitea-template"; do test -d "$p" && test ! -L "$p"; done; bin="$root/gitea-template/gitea-runner"; test -f "$bin" && test -x "$bin" && test ! -L "$bin"; lock="$root/gitea-active"; mkdir "$lock"; trap 'rm -rf -- "$lock"' EXIT; cd "$lock"; IFS= read -r instance; IFS= read -r name; IFS= read -r labels; IFS= read -r token; case "$instance" in https://*) ;; *) exit 2;; esac; case "$token" in ''|*[!a-zA-Z0-9_-]*) exit 2;; esac; printf '%s' "$token" > reg-token; unset token; printf 'runner:\n  file: .runner\n  capacity: 1\n  timeout: 1h\n  shutdown_timeout: 1h\n  insecure: false\ncache:\n  enabled: false\ncontainer:\n  privileged: false\n  docker_host: "-"\n  valid_volumes: []\n  volumes: []\n  bind_workdir: false\n  options: "--security-opt no-new-privileges"\n' > config.yaml; if [ "$1" = docker ]; then host=$("$2" context inspect "$3" --format '{{.Endpoints.docker.Host}}'); case "$host" in unix:///*) ;; *) exit 21;; esac; unset DOCKER_CONTEXT DOCKER_TLS_VERIFY DOCKER_CERT_PATH; export DOCKER_HOST="$host"; printf '  require_docker: true\n' >> config.yaml; else printf 'host:\n  workdir_parent: %s\n' 'work' >> config.yaml; fi; "$bin" -c config.yaml register --no-interactive --ephemeral --instance "$instance" --name "$name" --labels "$labels" --token-file reg-token >&2; rm -f -- reg-token; "$bin" -c config.yaml daemon"#;
const GITEA_WINDOWS_CHECK: &str = r#"$ErrorActionPreference='Stop'; $p=New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent()); if($p.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)){exit 2}; $root=Join-Path $env:LOCALAPPDATA 'lan-c0d3r\ci'; $src=Join-Path $root 'gitea-template'; foreach($path in @((Join-Path $env:LOCALAPPDATA 'lan-c0d3r'),$root,$src)){ $item=Get-Item -LiteralPath $path -Force; if(!$item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)){exit 3} }; $bin=Get-Item -LiteralPath (Join-Path $src 'gitea-runner.exe') -Force; if($bin.PSIsContainer -or ($bin.Attributes -band [IO.FileAttributes]::ReparsePoint)){exit 4}; if((& $bin.FullName --version) -notmatch '(^|\s)v?5\.\d+\.\d+(\s|$)'){exit 5}; $help=& $bin.FullName register --help; foreach($opt in @('--ephemeral','--token-file','--no-interactive')){if(!($help | Select-String -Quiet -SimpleMatch -Pattern $opt)){exit 6}}"#;
const GITEA_WINDOWS_LAUNCH: &str = r#"$ErrorActionPreference='Stop'; $p=New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent()); if($p.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)){exit 2}; $root=Join-Path $env:LOCALAPPDATA 'lan-c0d3r\ci'; $src=Join-Path $root 'gitea-template'; foreach($path in @((Join-Path $env:LOCALAPPDATA 'lan-c0d3r'),$root,$src)){ $item=Get-Item -LiteralPath $path -Force; if(!$item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)){exit 3} }; $bin=Get-Item -LiteralPath (Join-Path $src 'gitea-runner.exe') -Force; if($bin.PSIsContainer -or ($bin.Attributes -band [IO.FileAttributes]::ReparsePoint)){exit 4}; $lock=Join-Path $root 'gitea-active'; New-Item -ItemType Directory -Path $lock | Out-Null; function Remove-Tree($path){ $item=Get-Item -LiteralPath $path -Force; if($item.Attributes -band [IO.FileAttributes]::ReparsePoint){throw 'Reparse point in runner workspace'}; if($item.PSIsContainer){foreach($child in (Get-ChildItem -LiteralPath $path -Force)){Remove-Tree $child.FullName}}; Remove-Item -LiteralPath $path -Force }; $status=1; try { Set-Location -LiteralPath $lock; $instance=[Console]::In.ReadLine(); $name=[Console]::In.ReadLine(); $labels=[Console]::In.ReadLine(); $token=[Console]::In.ReadLine(); if($instance -notmatch '^https://' -or $token -cnotmatch '^[a-zA-Z0-9_-]+$'){throw 'Invalid runner input'}; $encoding=New-Object Text.UTF8Encoding($false); [IO.File]::WriteAllText((Join-Path $lock 'reg-token'),$token,$encoding); $token=$null; $cfg=@('runner:','  file: .runner','  capacity: 1','  timeout: 1h','  shutdown_timeout: 1h','  insecure: false','cache:','  enabled: false','container:','  privileged: false','  docker_host: "-"','  valid_volumes: []','  volumes: []','  bind_workdir: false','host:','  workdir_parent: work'); [IO.File]::WriteAllLines((Join-Path $lock 'config.yaml'),$cfg,$encoding); & $bin.FullName -c config.yaml register --no-interactive --ephemeral --instance $instance --name $name --labels $labels --token-file reg-token; if($LASTEXITCODE -ne 0){throw 'Runner registration failed'}; Remove-Item -LiteralPath (Join-Path $lock 'reg-token') -Force; & $bin.FullName -c config.yaml daemon; $status=$LASTEXITCODE } finally { Set-Location -LiteralPath $root; Remove-Tree $lock }; exit $status"#;

#[derive(Debug)]
enum Launcher {
    Posix {
        docker: String,
        context: String,
        mode: &'static str,
    },
    Windows,
}

impl Launcher {
    async fn prepare(session: &Session, config: &Config, cap: &Capabilities) -> Result<Self> {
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
                mode: "docker",
            }
        } else {
            Self::Posix {
                docker: String::new(),
                context: String::new(),
                mode: "host",
            }
        };
        let cmd = match &launcher {
            Self::Posix {
                docker,
                context,
                mode,
            } => sh(CHECK, &[mode, docker, context])?,
            Self::Windows => RemoteCommand::windows_powershell(GITEA_WINDOWS_CHECK),
        };
        let output = session
            .exec(&cmd, None, Duration::from_secs(30))
            .await
            .map_err(|_| "Could not verify the official Gitea Runner through SSH.")?;
        if output.status != Some(0) {
            return Err("Prepare the official Gitea Runner 5.x binary and local Docker context as documented.".into());
        }
        if config.mode == Mode::Container {
            let platform = std::str::from_utf8(&output.stdout)
                .map_err(|_| "Invalid Docker platform.")?
                .trim();
            let valid = match architecture(cap)? {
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
    fn command(&self) -> Result<RemoteCommand> {
        match self {
            Self::Posix {
                docker,
                context,
                mode,
            } => sh(LAUNCH, &[mode, docker, context]),
            Self::Windows => Ok(RemoteCommand::windows_powershell(GITEA_WINDOWS_LAUNCH)),
        }
    }
}

impl Manager {
    pub(super) async fn run_gitea(
        &self,
        access: Access,
        machine: &Machine,
        config: Config,
        registry: Gitea,
        mut control: watch::Receiver<Control>,
    ) -> Result<()> {
        let api = registry.connect().await?;
        api.verify_scope().await?;
        if *control.borrow() != Control::Run {
            return Ok(());
        }
        let cap = access
            .detect(machine)
            .await
            .map_err(|_| "Could not detect the machine over verified SSH.")?
            .capabilities;
        validate_target(&config, &cap)?;
        let suffix = if config.mode == Mode::Container {
            ":docker://docker.gitea.com/runner-images:ubuntu-latest"
        } else {
            ":host"
        };
        let tags = labels(&config, &cap, machine.id)?
            .into_iter()
            .map(|l| format!("{l}{suffix}"))
            .collect::<Vec<_>>()
            .join(",");
        let session = access
            .session(machine)
            .await
            .map_err(|_| "Could not open the verified SSH session.")?;
        let result=async {
            let launcher=Launcher::prepare(&session,&config,&cap).await?;
            while *control.borrow() == Control::Run {
                api.verify_scope().await?;
                if *control.borrow()!=Control::Run {break;}
                let mut nonce=[0u8;8]; getrandom::fill(&mut nonce).map_err(|_|"Could not generate runner identity.")?;
                let nonce=nonce.iter().map(|b|format!("{b:02x}")).collect::<String>();
                let name=format!("lan-c0d3r-{}-{nonce}",machine.id);
                self.change(machine.id,State::Starting,None,Some(name.clone()));
                let token=api.registration_token().await?;
                if *control.borrow()!=Control::Run {break;}
                let command=launcher.command()?;
                let mut input=format!("{}\n{name}\n{tags}\n{token}\n",api.base).into_bytes();
                drop(token);
                let started=Instant::now();
                let mut id=None;
                let mut paused=false;
                let mut idle_after_pause=0u8;
                let mut revoked=false;
                let mut revoked_at=None;
                let mut interval=tokio::time::interval(Duration::from_secs(10));
                interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                let output={
                    let runner=session.exec(&command,Some(&input),RUN_TIMEOUT);
                    tokio::pin!(runner);
                    loop {
                        tokio::select! {
                            result=&mut runner=>break result.map(Some).map_err(|_|"Gitea Runner SSH connection ended or timed out.".to_string()),
                            _=control.changed()=>{},
                            _=interval.tick()=>{
                                if let Some(at)=revoked_at {
                                    if Instant::now().duration_since(at)>=Duration::from_secs(30) {break Err("Gitea registration was revoked but the local runner did not confirm exit; check the dedicated host.".into());}
                                    continue;
                                }
                                let requested=*control.borrow_and_update();
                                if id.is_none() && started.elapsed()>Duration::from_secs(90) {break Err("Gitea runner registration could not be confirmed; check the instance and dedicated host.".into());}
                                let remote=match id {Some(id)=>api.status(id,&name).await,None=>api.find(&name).await};
                                match remote {
                                    Ok(Some(slot))=>{
                                        id=Some(slot.id);
                                        if !slot.ephemeral {api.remove(slot.id,&name).await?; break Err("Gitea did not create an ephemeral runner.".into());}
                                        if requested==Control::Force {
                                            if api.remove(slot.id,&name).await.is_ok(){revoked=true;revoked_at=Some(Instant::now());continue;}
                                            self.change(machine.id,State::Draining,Some("Gitea revocation could not be confirmed.".into()),None);
                                        } else if requested==Control::Drain {
                                            if !paused {paused=api.pause(slot.id,&name).await.is_ok(); idle_after_pause=0;}
                                            else if slot.disabled && !slot.busy && slot.status.eq_ignore_ascii_case("online") && matches!(api.has_active_job(slot.id).await, Ok(false)) {idle_after_pause+=1;} else {idle_after_pause=0;}
                                            // Require two post-pause idle observations before removing an idle daemon.
                                            // An accepted job is allowed to finish; never revoke a reported busy slot.
                                            if paused && idle_after_pause>=2 && api.remove(slot.id,&name).await.is_ok(){revoked=true;revoked_at=Some(Instant::now());continue;}
                                        } else if slot.busy {self.change(machine.id,State::RunningJob,None,None);}
                                        else if slot.status.eq_ignore_ascii_case("online") && !slot.disabled { match api.has_active_job(slot.id).await { Ok(true)=>self.change(machine.id,State::RunningJob,None,None), Ok(false)=>self.change(machine.id,State::Idle,None,None), Err(_)=>self.change(machine.id,State::Unknown,Some("Gitea job status is unavailable.".into()),None) } }
                                        else {self.change(machine.id,State::Starting,None,None);}
                                    }
                                    Ok(None)=>{if id.is_some() && requested!=Control::Run {revoked=true;revoked_at=Some(Instant::now());continue;} self.change(machine.id,State::Starting,None,None);}
                                    Err(_)=>{idle_after_pause=0; self.change(machine.id,State::Unknown,Some("Gitea runner status is unavailable.".into()),None);}
                                }
                            }
                        }
                    }
                };
                input.fill(0);
                if !revoked { if let Some(known)=id { api.remove(known,&name).await?; } else if let Some(slot)=api.find(&name).await? { api.remove(slot.id,&name).await?; } }
                if revoked { output?; return Ok(()); }
                let output=output?.ok_or("Gitea Runner did not report an exit status.")?;
                if output.status!=Some(0) {return Err("Gitea Runner exited unsuccessfully. Check its official logs and template.".into());}
                if *control.borrow()!=Control::Run {break;}
                if started.elapsed()<Duration::from_secs(3) {return Err("Gitea Runner exited before a normal job could complete.".into());}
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
    use axum::{
        Json, Router,
        extract::State as AxumState,
        http::{HeaderMap, StatusCode},
        routing::{get, post},
    };
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    #[test]
    fn instance_origin_is_explicit_https_and_denies_special_addresses() {
        assert!(origin("https://git.example.test:8443").is_ok());
        assert!(origin("https://192.168.1.7").is_ok());
        for url in [
            "http://git.example.test",
            "https://user:password@git.example.test",
            "https://git.example.test/path",
            "https://git.example.test/?a=b",
            "https://git.example.test/#x",
            "https://127.0.0.1",
            "https://169.254.169.254",
            "https://100.100.100.200",
            "https://[::1]",
            "https://[::ffff:127.0.0.1]",
            "https://[fd00:ec2::254]",
            "https://localhost",
        ] {
            assert!(origin(url).is_err(), "{url}");
        }
        assert!(!allowed_ip("169.254.1.1".parse().unwrap()));
        assert!(allowed_ip("192.168.1.10".parse().unwrap()));
    }

    #[tokio::test]
    async fn scoped_registration_lookup_disable_and_exact_removal() {
        crate::tunnel::https::install_crypto_provider();
        let private = Arc::new(AtomicBool::new(false));
        let slot = || json!({"id":42,"name":"owned-slot","status":"online","busy":false,"disabled":true,"ephemeral":true});
        let service=Router::new()
            .route("/api/v1/repos/owner/repo",get(|AxumState(private): AxumState<Arc<AtomicBool>>| async move {Json(json!({"private":private.load(Ordering::SeqCst),"permissions":{"admin":true}}))}))
            .route("/api/v1/repos/owner/repo/actions/runners/registration-token",post(|headers:HeaderMap| async move {assert_eq!(headers["authorization"],"token fake_management_token");Json(json!({"token":"fake_repo_registration_token"}))}))
            .route("/api/v1/repos/owner/repo/actions/runners",get(move ||async move {Json(json!({"total_count":2,"runners":[slot(),{"id":50,"name":"someone-else","status":"online","busy":true,"disabled":false,"ephemeral":false}]}))}))
            .route("/api/v1/repos/owner/repo/actions/jobs",get(||async {Json(json!({"total_count":1,"jobs":[{"runner_id":42,"status":"in_progress"}]}))}))
            .route("/api/v1/repos/owner/repo/actions/runners/42",get(move || async move{Json(slot())}).patch(move |Json(body):Json<Value>|async move{assert_eq!(body,json!({"disabled":true}));Json(slot())}).delete(||async{StatusCode::NO_CONTENT}))
            .with_state(private.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, service).await.unwrap() });
        let api = Api {
            client: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap(),
            base,
            prefix: "/api/v1/repos/owner/repo".into(),
            token: "fake_management_token".into(),
        };
        assert!(api.verify_scope().await.unwrap_err().contains("private"));
        private.store(true, Ordering::SeqCst);
        api.verify_scope().await.unwrap();
        assert_eq!(
            api.registration_token().await.unwrap(),
            "fake_repo_registration_token"
        );
        let slot = api.find("owned-slot").await.unwrap().unwrap();
        assert_eq!(slot.id, 42);
        assert!(slot.ephemeral);
        assert!(api.find("missing").await.unwrap().is_none());
        assert!(api.has_active_job(42).await.unwrap());
        assert!(!api.has_active_job(50).await.unwrap());
        assert!(api.remove(42, "someone-else").await.is_err());
        api.pause(42, "owned-slot").await.unwrap();
        api.remove(42, "owned-slot").await.unwrap();
        server.abort();
    }

    #[cfg(unix)]
    #[test]
    fn launcher_removes_registration_token_before_ephemeral_daemon() {
        use std::{
            io::Write,
            os::unix::fs::PermissionsExt,
            process::{Command, Stdio},
        };
        if Command::new("id").arg("-u").output().unwrap().stdout == b"0\n" {
            return;
        }
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).unwrap();
        let suffix = nonce.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let home = std::env::temp_dir().join(format!("lan-c0d3r-gitea-{suffix}"));
        let root = home.join(".local/share/lan-c0d3r/ci");
        let tpl = root.join("gitea-template");
        std::fs::create_dir_all(&tpl).unwrap();
        let bin = tpl.join("gitea-runner");
        std::fs::write(&bin,r#"#!/bin/sh
set -eu
[ "$1" = -c ] && [ "$2" = config.yaml ]
if [ "$3" = register ]; then
  [ "$4" = --no-interactive ] && [ "$5" = --ephemeral ]
  [ "$(cat reg-token)" = fake_repo_registration_token ]
  [ "$(stat -c '%a' reg-token 2>/dev/null || stat -f '%Lp' reg-token)" = 600 ]
  [ "$6 $7" = '--instance https://git.example.test' ]
  [ "$8 $9" = '--name owned-slot' ]
  shift 9; [ "$1 $2" = '--labels lan-c0d3r:docker://docker.gitea.com/runner-images:ubuntu-latest' ]; [ "$3 $4" = '--token-file reg-token' ]
else
  [ "$3" = daemon ] && [ ! -e reg-token ] && [ -z "${token:-}" ]
  grep -q '^  docker_host: "-"$' config.yaml
  grep -q '^  privileged: false$' config.yaml
  grep -q '^  require_docker: true$' config.yaml
  grep -q '^  valid_volumes: \[\]$' config.yaml
  grep -q '^  insecure: false$' config.yaml
  [ "$DOCKER_HOST" = unix:///tmp/docker.sock ]
  echo slot-ok
fi
"#).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
        let docker = home.join("docker");
        std::fs::write(&docker, "#!/bin/sh\necho unix:///tmp/docker.sock\n").unwrap();
        std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o700)).unwrap();
        let cmd = Launcher::Posix {
            docker: docker.to_str().unwrap().into(),
            context: "local".into(),
            mode: "docker",
        }
        .command()
        .unwrap();
        assert!(!cmd.as_str().contains("fake_repo_registration_token"));
        let mut child = Command::new("/bin/sh")
            .arg("-c")
            .arg(cmd.as_str())
            .env("HOME", &home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(b"https://git.example.test\nowned-slot\nlan-c0d3r:docker://docker.gitea.com/runner-images:ubuntu-latest\nfake_repo_registration_token\n").unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"slot-ok\n");
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
        std::fs::remove_dir_all(&home).unwrap();
    }
    #[test]
    fn windows_command_fits() {
        assert!(Launcher::Windows.command().unwrap().as_str().len() < 8000);
    }
}
