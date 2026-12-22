//! Forgejo's modern repository API creates server-enforced ephemeral runner
//! credentials. Allocate a runner only for a matching queued job handle; unlike
//! a waiting JIT registration, disabling an idle machine needs no revocation.
use super::{
    Config, Control, Manager, Mode, RUN_TIMEOUT, Result, State, architecture,
    gitea::{Api, Gitea},
    labels, sh, validate_target,
};
use crate::{
    access::Access, detect::Capabilities, machines::Machine, remote::RemoteCommand, ssh::Session,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::sync::watch;

pub(super) struct Forgejo(Gitea);
impl Forgejo {
    pub(super) fn new(
        instance: &str,
        owner: &str,
        repo: &str,
        token: super::Credential,
    ) -> Result<Self> {
        Ok(Self(Gitea::new(instance, owner, repo, token)?))
    }
}

#[derive(Deserialize)]
struct Job {
    handle: String,
    repo_id: u64,
    runs_on: Option<Vec<String>>,
    status: String,
}
#[derive(Deserialize)]
struct Credential {
    id: u64,
    uuid: String,
    token: String,
}
#[derive(Deserialize)]
struct Runner {
    id: u64,
    uuid: String,
    name: String,
    repo_id: u64,
    ephemeral: bool,
    status: String,
}

fn uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

async fn private_repo(api: &Api) -> Result<u64> {
    let info = api
        .request(reqwest::Method::GET, "", None)
        .await?
        .ok_or("Forgejo repository not found.")?;
    if info.get("private").and_then(Value::as_bool) != Some(true)
        || info
            .get("permissions")
            .and_then(|v| v.get("admin"))
            .and_then(Value::as_bool)
            != Some(true)
    {
        return Err(
            "Forgejo requires a private repository and repository administrator permission.".into(),
        );
    }
    info.get("id")
        .and_then(Value::as_u64)
        .filter(|id| *id != 0)
        .ok_or("Forgejo did not return a valid repository ID.".into())
}

async fn pending(api: &Api, repo: u64, tags: &[String]) -> Result<Vec<Job>> {
    // The Forgejo runner queue returns a bare array (or null when empty), not
    // Gitea's wrapped runner/job list. Tags are validated by Config/labels().
    let suffix = format!("/actions/runners/jobs?labels={}", tags.join(","));
    let data = api
        .request(reqwest::Method::GET, &suffix, None)
        .await?
        .ok_or(
            "Forgejo runner queue API is unavailable (Forgejo 15+ with job handles required).",
        )?;
    if data.is_null() {
        return Ok(Vec::new());
    }
    let jobs: Vec<Job> = serde_json::from_value(data).map_err(
        |_| "Forgejo returned invalid queued jobs; a modern job-handle API is required.",
    )?;
    Ok(jobs
        .into_iter()
        .filter(|j| {
            j.repo_id == repo
                && j.status == "waiting"
                && uuid(&j.handle)
                && j.runs_on.as_ref().is_some_and(|labels| {
                    !labels.is_empty() && labels.iter().all(|tag| tags.contains(tag))
                })
        })
        .collect())
}

async fn runner(
    api: &Api,
    id: u64,
    repo: u64,
    name: &str,
    expected_uuid: &str,
) -> Result<Option<Runner>> {
    let Some(value) = api
        .request(
            reqwest::Method::GET,
            &format!("/actions/runners/{id}"),
            None,
        )
        .await?
    else {
        return Ok(None);
    };
    let r: Runner = serde_json::from_value(value).map_err(|_| "Invalid Forgejo runner status.")?;
    if r.id != id || r.repo_id != repo || r.name != name || r.uuid != expected_uuid {
        return Err("Forgejo runner identity changed.".into());
    }
    Ok(Some(r))
}
async fn remove(api: &Api, id: u64, repo: u64, name: &str, expected_uuid: &str) -> Result<()> {
    if runner(api, id, repo, name, expected_uuid).await?.is_some() {
        api.request(
            reqwest::Method::DELETE,
            &format!("/actions/runners/{id}"),
            None,
        )
        .await?;
    }
    Ok(())
}
async fn create(api: &Api, repo: u64, name: &str) -> Result<Credential> {
    let value = api
        .request(
            reqwest::Method::POST,
            "/actions/runners",
            Some(json!({"name":name,"ephemeral":true})),
        )
        .await?
        .ok_or("Forgejo runner creation API is unavailable.")?;
    let c: Credential = serde_json::from_value(value)
        .map_err(|_| "Forgejo returned an invalid runner credential.")?;
    if c.id == 0 || !uuid(&c.uuid) {
        return Err("Forgejo returned an invalid runner identity.".into());
    }
    let state = runner(api, c.id, repo, name, &c.uuid).await?;
    if !state.as_ref().is_some_and(|r| r.ephemeral)
        || c.token.len() != 40
        || !c.token.bytes().all(|b| b.is_ascii_hexdigit())
    {
        remove(api, c.id, repo, name, &c.uuid).await?;
        return Err("Forgejo did not create a valid ephemeral runner.".into());
    }
    Ok(c)
}

const IMAGE: &str = "data.forgejo.org/forgejo/runner:13";
const CHECK_NATIVE: &str = r#"set -eu; test "$(id -u)" != 0; root="$HOME/.local/share/lan-c0d3r/ci"; for p in "$HOME/.local" "$HOME/.local/share" "$HOME/.local/share/lan-c0d3r" "$root" "$root/forgejo-template"; do test -d "$p" && test ! -L "$p"; done; bin="$root/forgejo-template/forgejo-runner"; test -f "$bin" && test -x "$bin" && test ! -L "$bin"; help=$("$bin" one-job --help); for opt in --handle --token-url --label --uuid; do printf '%s\n' "$help" | grep -q -- "$opt"; done"#;
const PREPARE_DOCKER: &str = r#"set -eu; d=$1; ctx=$2; host=$("$d" context inspect "$ctx" --format '{{.Endpoints.docker.Host}}'); case "$host" in unix:///*) ;; *) exit 21;; esac; "$d" --context "$ctx" pull "$3" >&2; "$d" --context "$ctx" image inspect --format '{{.Os}}/{{.Architecture}} {{.Id}}' "$3""#;
// The manager container has the local daemon socket; job containers must NOT.
// A fresh, inspected official manager image and ephemeral config are used for
// each queued job. No socket is mounted into jobs by docker_host: '-'.
const DOCKER_LAUNCH: &str = r#"set -eu; d=$1; ctx=$2; name=$3; image=$4; owner=$5; host=$("$d" context inspect "$ctx" --format '{{.Endpoints.docker.Host}}'); case "$host" in unix:///*) ;; *) exit 21;; esac; socket=${host#unix://}; if [ "$6" = macos ]; then socket=/var/run/docker.sock; fi; case "$socket" in *[!a-zA-Z0-9_./:@-]*) exit 21;; esac; exec "$d" --context "$ctx" run --rm -i --pull=never --name "$name" --label "lan-c0d3r.ci=$owner" --cap-drop=ALL --security-opt no-new-privileges --user 0:0 --mount "type=bind,source=$socket,target=/var/run/docker.sock" --entrypoint /bin/sh "$image" -c "$7""#;
const DOCKER_STOP: &str = r#"set -eu; d=$1; ctx=$2; host=$("$d" context inspect "$ctx" --format '{{.Endpoints.docker.Host}}'); case "$host" in unix:///*) ;; *) exit 21;; esac; name=$3; actual=$("$d" --context "$ctx" inspect --format '{{index .Config.Labels "lan-c0d3r.ci"}}' "$name" 2>/dev/null) || exit 0; test "$actual" = "$4"; "$d" --context "$ctx" rm -f "$name""#;
// All values supplied on raw SSH stdin are constrained by the API/label parser.
// The token is read from a 0600 file via the official token-url option, never
// argv or a Docker environment variable. The ephemeral job handle is explicit.
const CONTAINER_INNER: &str = r#"set -eu; umask 077; test -S /var/run/docker.sock; export DOCKER_HOST=unix:///var/run/docker.sock; unset DOCKER_CONTEXT DOCKER_TLS_VERIFY DOCKER_CERT_PATH; work=$(mktemp -d /tmp/lan-c0d3r-forgejo.XXXXXXXX); trap 'rm -rf -- "$work"' EXIT; cd "$work"; IFS= read -r instance; IFS= read -r uuid; IFS= read -r handle; IFS= read -r tags; IFS= read -r token; case "$instance" in https://*) ;; *) exit 2;; esac; case "$token" in ''|*[!0-9a-fA-F]*) exit 2;; esac; printf '%s' "$token" > token; unset token; printf 'runner:\n  capacity: 1\n  timeout: 1h\n  shutdown_timeout: 1h\n  insecure: false\ncache:\n  enabled: false\ncontainer:\n  privileged: false\n  docker_host: "-"\n  valid_volumes: []\n  network: ""\n  options: "--security-opt no-new-privileges"\n' > config.yaml; set --; oldifs=$IFS; IFS=,; for tag in $tags; do set -- "$@" --label "$tag:docker://docker.io/library/node:24-bookworm"; done; IFS=$oldifs; forgejo-runner one-job --config config.yaml --url "$instance" --uuid "$uuid" --handle "$handle" --token-url "file://$work/token" "$@""#;
const NATIVE_LAUNCH: &str = r#"set -eu; umask 077; test "$(id -u)" != 0; root="$HOME/.local/share/lan-c0d3r/ci"; for p in "$HOME/.local" "$HOME/.local/share" "$HOME/.local/share/lan-c0d3r" "$root" "$root/forgejo-template"; do test -d "$p" && test ! -L "$p"; done; bin="$root/forgejo-template/forgejo-runner"; test -f "$bin" && test -x "$bin" && test ! -L "$bin"; lock="$root/forgejo-active"; mkdir "$lock"; trap 'rm -rf -- "$lock"' EXIT; cd "$lock"; IFS= read -r instance; IFS= read -r uuid; IFS= read -r handle; IFS= read -r tags; IFS= read -r token; case "$instance" in https://*) ;; *) exit 2;; esac; case "$token" in ''|*[!0-9a-fA-F]*) exit 2;; esac; printf '%s' "$token" > token; unset token; printf 'runner:\n  capacity: 1\n  timeout: 1h\n  shutdown_timeout: 1h\n  insecure: false\ncache:\n  enabled: false\ncontainer:\n  privileged: false\n  docker_host: "-"\n  valid_volumes: []\n  network: ""\nhost:\n  workdir_parent: work\n' > config.yaml; set --; oldifs=$IFS; IFS=,; for tag in $tags; do set -- "$@" --label "$tag:host"; done; IFS=$oldifs; "$bin" one-job --config config.yaml --url "$instance" --uuid "$uuid" --handle "$handle" --token-url "file://$lock/token" "$@""#;

#[derive(Debug)]
enum Launcher {
    Container {
        docker: String,
        context: String,
        image: String,
        os: String,
    },
    Native,
}
impl Launcher {
    async fn prepare(session: &Session, config: &Config, cap: &Capabilities) -> Result<Self> {
        if config.mode == Mode::Native {
            let out = session
                .exec(&sh(CHECK_NATIVE, &[])?, None, Duration::from_secs(30))
                .await
                .map_err(|_| "Could not verify the native Forgejo Runner.")?;
            if out.status != Some(0) {
                return Err("Prepare the official Forgejo Runner 13.x binary with one-job/handle support as documented.".into());
            }
            return Ok(Self::Native);
        }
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
        let out = session
            .exec(
                &sh(PREPARE_DOCKER, &[&docker, &context, IMAGE])?,
                None,
                Duration::from_secs(600),
            )
            .await
            .map_err(|_| "Could not prepare the official Forgejo runner image.")?;
        if out.status != Some(0) {
            return Err("The selected Docker context must be a working local Unix socket.".into());
        }
        let raw = std::str::from_utf8(&out.stdout).map_err(|_| "Invalid Docker image response.")?;
        let (platform, image) = raw
            .trim()
            .split_once(' ')
            .ok_or("Invalid Docker image platform response.")?;
        let expected = if architecture(cap)? == "X64" {
            "linux/amd64"
        } else {
            "linux/arm64"
        };
        if platform != expected
            || !image
                .strip_prefix("sha256:")
                .is_some_and(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err("Forgejo runner image platform or immutable image ID is invalid.".into());
        }
        Ok(Self::Container {
            docker,
            context,
            image: image.into(),
            os: cap.os.clone(),
        })
    }
    fn command(&self, local: &str, name: &str) -> Result<RemoteCommand> {
        match self {
            Self::Native => sh(NATIVE_LAUNCH, &[]),
            Self::Container {
                docker,
                context,
                image,
                os,
            } => sh(
                DOCKER_LAUNCH,
                &[docker, context, local, image, name, os, CONTAINER_INNER],
            ),
        }
    }
    async fn force_stop(&self, session: &Session, local: &str, name: &str) -> Result<()> {
        if let Self::Container {
            docker, context, ..
        } = self
        {
            let out = session
                .exec(
                    &sh(DOCKER_STOP, &[docker, context, local, name])?,
                    None,
                    Duration::from_secs(20),
                )
                .await
                .map_err(|_| "Could not confirm removal of the local Forgejo runner container.")?;
            if out.status != Some(0) {
                return Err(
                    "Could not confirm removal of the local Forgejo runner container.".into(),
                );
            }
        }
        Ok(())
    }
}

impl Manager {
    pub(super) async fn run_forgejo(
        &self,
        access: Access,
        machine: &Machine,
        config: Config,
        forgejo: Forgejo,
        mut control: watch::Receiver<Control>,
    ) -> Result<()> {
        let api = forgejo.0.connect().await?;
        let repo = private_repo(&api).await?;
        if *control.borrow() != Control::Run {
            return Ok(());
        }
        let cap = access
            .detect(machine)
            .await
            .map_err(|_| "Could not detect the machine over verified SSH.")?
            .capabilities;
        validate_target(&config, &cap)?;
        let tags = labels(&config, &cap, machine.id)?;
        let tag_csv = tags.join(",");
        let session = access
            .session(machine)
            .await
            .map_err(|_| "Could not open the verified SSH session.")?;
        let local = format!("lan-c0d3r-ci-{}", machine.id);
        let result=async {
            let launcher=Launcher::prepare(&session,&config,&cap).await?;
            let mut last_unclaimed: Option<(String, u8)> = None;
            while *control.borrow()==Control::Run {
                if private_repo(&api).await?!=repo{return Err("Forgejo repository identity changed.".into());}
                let jobs=pending(&api,repo,&tags).await?;
                if *control.borrow()!=Control::Run{break;}
                let Some(job)=jobs.into_iter().next() else{
                    self.change(machine.id,State::Idle,Some("Waiting for a matching Forgejo job; no runner is registered while idle.".into()),None);
                    tokio::select!{_=control.changed()=>{},_=tokio::time::sleep(Duration::from_secs(10))=>{}};
                    continue;
                };
                let mut nonce=[0u8;8];getrandom::fill(&mut nonce).map_err(|_|"Could not generate runner identity.")?;
                let nonce=nonce.iter().map(|b|format!("{b:02x}")).collect::<String>();let name=format!("lan-c0d3r-{}-{nonce}",machine.id);
                self.change(machine.id,State::Starting,None,Some(name.clone()));
                let credential=create(&api,repo,&name).await?;let id=credential.id;let uuid=credential.uuid;
                if *control.borrow()!=Control::Run{remove(&api,id,repo,&name,&uuid).await?;break;}
                let cmd=match launcher.command(&local,&name){Ok(cmd)=>cmd,Err(e)=>{remove(&api,id,repo,&name,&uuid).await?;return Err(e);}};
                let mut input=format!("{}\n{uuid}\n{}\n{tag_csv}\n{}\n",api.base,job.handle,credential.token).into_bytes();
                let mut revoked=false;let mut interval=tokio::time::interval(Duration::from_secs(10));interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                let output={let runner_cmd=session.exec(&cmd,Some(&input),RUN_TIMEOUT);tokio::pin!(runner_cmd);loop{
                    let requested=*control.borrow_and_update();
                    if requested==Control::Force && remove(&api,id,repo,&name,&uuid).await.is_ok(){revoked=true;break Ok(None);}
                    tokio::select!{
                        result=&mut runner_cmd=>break result.map(Some).map_err(|_|"Forgejo Runner SSH connection ended or timed out.".to_string()),
                        _=control.changed()=>{},
                        _=interval.tick()=>{match runner(&api,id,repo,&name,&uuid).await{
                            Ok(Some(r)) if r.status=="active"=>self.change(machine.id,State::RunningJob,None,None),
                            Ok(Some(_))=>self.change(machine.id,State::Starting,None,None),
                            Ok(None)=>self.change(machine.id,State::Starting,Some("The ephemeral Forgejo job is finishing.".into()),None),
                            Err(_)=>self.change(machine.id,State::Unknown,Some("Forgejo runner status is unavailable.".into()),None),
                        }}
                    }
                }};
                input.fill(0);
                let removed=remove(&api,id,repo,&name,&uuid).await;
                if revoked{launcher.force_stop(&session,&local,&name).await?;return removed;}
                removed?;
                let out=output?.ok_or("Forgejo Runner did not report an exit status.")?;
                if *control.borrow()!=Control::Run{break;}
                // If another runner claimed the specific queued job, one-job can
                // exit without running it. Do not fetch any other job with this
                // credential. A still-queued job with a failed launcher is a real error.
                if pending(&api,repo,&tags).await?.iter().any(|j|j.handle==job.handle){
                    let attempts=last_unclaimed.as_ref().filter(|(h,_)|h==&job.handle).map_or(1,|(_,n)|n+1);
                    if out.status!=Some(0) || attempts>=3{return Err("Forgejo Runner could not accept the queued job. Check runner requirements and logs.".into());}
                    last_unclaimed=Some((job.handle,attempts));
                }else{last_unclaimed=None;}
                tokio::select!{_=control.changed()=>{},_=tokio::time::sleep(Duration::from_secs(10))=>{}};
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
        routing::get,
    };
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    const UUID: &str = "392c9434-6bb9-454b-b9ff-646875cf6691";
    const HANDLE: &str = "18e9cf40-c2f6-409f-b832-b945ea7dc79b";
    // Synthetic fixture, not a credential from a real instance.
    const TOKEN: &str = "0000000000000000000000000000000000000000";

    #[tokio::test]
    async fn private_queue_and_ephemeral_registration_are_repo_scoped() {
        crate::tunnel::https::install_crypto_provider();
        let private = Arc::new(AtomicBool::new(false));
        let app=Router::new()
            .route("/api/v1/repos/owner/repo",get(|AxumState(private): AxumState<Arc<AtomicBool>>| async move {Json(json!({"id":9,"private":private.load(Ordering::SeqCst),"permissions":{"admin":true}}))}))
            .route("/api/v1/repos/owner/repo/actions/runners/jobs",get(||async{Json(json!([
                {"handle":HANDLE,"repo_id":9,"status":"waiting","runs_on":["lan-c0d3r-7"]},
                {"handle":UUID,"repo_id":10,"status":"waiting","runs_on":["lan-c0d3r-7"]},
                {"handle":UUID,"repo_id":9,"status":"waiting","runs_on":["other"]},
                {"handle":UUID,"repo_id":9,"status":"waiting","runs_on":null}
            ]))}))
            .route("/api/v1/repos/owner/repo/actions/runners",axum::routing::post(|headers:HeaderMap,Json(body):Json<Value>|async move{assert_eq!(headers["authorization"],"token fake_management_token");assert_eq!(body,json!({"name":"test-slot","ephemeral":true}));(StatusCode::CREATED,Json(json!({"id":42,"uuid":UUID,"token":TOKEN}))) }))
            .route("/api/v1/repos/owner/repo/actions/runners/42",get(||async{Json(json!({"id":42,"uuid":UUID,"name":"test-slot","repo_id":9,"ephemeral":true,"status":"active"}))}).delete(||async{StatusCode::NO_CONTENT}))
            .with_state(private.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let api = Api::test_client(base, "/api/v1/repos/owner/repo", "fake_management_token");
        assert!(private_repo(&api).await.is_err());
        private.store(true, Ordering::SeqCst);
        assert_eq!(private_repo(&api).await.unwrap(), 9);
        let jobs = pending(&api, 9, &["lan-c0d3r-7".into()]).await.unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].handle, HANDLE);
        let slot = create(&api, 9, "test-slot").await.unwrap();
        assert_eq!(slot.id, 42);
        assert_eq!(slot.uuid, UUID);
        assert_eq!(slot.token, TOKEN);
        assert_eq!(
            runner(&api, 42, 9, "test-slot", UUID)
                .await
                .unwrap()
                .unwrap()
                .status,
            "active"
        );
        assert!(remove(&api, 42, 10, "test-slot", UUID).await.is_err());
        remove(&api, 42, 9, "test-slot", UUID).await.unwrap();
        server.abort();
    }

    #[cfg(unix)]
    #[test]
    fn native_runner_targets_a_single_handle_and_cleans_private_token() {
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
        let home = std::env::temp_dir().join(format!("lan-c0d3r-forgejo-{suffix}"));
        let root = home.join(".local/share/lan-c0d3r/ci");
        let tpl = root.join("forgejo-template");
        std::fs::create_dir_all(&tpl).unwrap();
        let bin = tpl.join("forgejo-runner");
        std::fs::write(&bin,r#"#!/bin/sh
set -eu
[ "$1 $2 $3" = 'one-job --config config.yaml' ]; [ "$4 $5" = '--url https://git.example.test' ]; [ "$6 $7" = '--uuid 392c9434-6bb9-454b-b9ff-646875cf6691' ]; [ "$8 $9" = '--handle 18e9cf40-c2f6-409f-b832-b945ea7dc79b' ]; shift 9; [ "$1" = --token-url ]; [ "$2" = "file://$(pwd)/token" ]; [ "$(stat -c '%a' token 2>/dev/null || stat -f '%Lp' token)" = 600 ]; [ "$(cat token)" = 0000000000000000000000000000000000000000 ]; [ "$3 $4 $5 $6" = '--label lan-c0d3r:host --label Linux:host' ]; [ "$#" = 6 ]; [ -z "${token:-}" ]; grep -q '^  docker_host: "-"$' config.yaml; grep -q '^  privileged: false$' config.yaml; echo slot-ok
"#).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
        let cmd = Launcher::Native.command("local", "name").unwrap();
        assert!(!cmd.as_str().contains(TOKEN));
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
            .write_all(
                format!("https://git.example.test\n{UUID}\n{HANDLE}\nlan-c0d3r,Linux\n{TOKEN}\n")
                    .as_bytes(),
            )
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"slot-ok\n");
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
        std::fs::remove_dir_all(&home).unwrap();
    }
    #[test]
    fn manager_socket_is_not_mounted_into_job_containers() {
        let cmd = Launcher::Container {
            docker: "/usr/bin/docker".into(),
            context: "colima".into(),
            image: "sha256:test".into(),
            os: "macos".into(),
        }
        .command("local", "slot")
        .unwrap();
        assert!(cmd.as_str().contains("--cap-drop=ALL"));
        assert!(cmd.as_str().contains("docker_host: \"-\""));
        assert!(cmd.as_str().contains("valid_volumes: []"));
        assert!(!cmd.as_str().contains("--privileged"));
        assert!(!cmd.as_str().contains(TOKEN));
    }
}
