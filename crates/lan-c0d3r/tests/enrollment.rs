//! A machine's SSH set-up through the HTTP API, against a test SSH server:
//! enrollment, host key pinning, detection, rotation, a changed host key,
//! reset, sleep, installing tmux and unenrollment.

mod common;

use common::enroll::{enrollment, install, machine_for, pin, post, ready_machine};
use common::sshd::TestSshd;
use common::start;
use lan_c0d3r::detect::Tool;
use lan_c0d3r::keys::{self, KeyRole};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

/// The lines in the machine's `authorized_keys`.
fn lines(sshd: &TestSshd) -> Vec<String> {
    sshd.authorized_keys().lines().map(str::to_string).collect()
}

#[tokio::test]
async fn a_machine_is_enrolled_pinned_and_detected() {
    let app = start().await;
    let sshd = TestSshd::start("enroll").await;
    let id = machine_for(&app, &sshd).await;

    let shown = enrollment(&app, id).await;
    assert_eq!(shown["state"], "needs_host_key");
    assert_eq!(shown["gateway_address"], "127.0.0.1");
    let line = shown["line"].as_str().unwrap();
    assert!(
        line.starts_with(
            "from=\"127.0.0.1\",restrict,pty,port-forwarding,permitopen=\"127.0.0.1:5900\" ssh-ed25519 ",
        ),
        "{line}"
    );
    assert!(line.ends_with(&format!(":{id}")), "{line}");
    assert_eq!(
        shown["fingerprint_command"],
        "ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub"
    );
    assert_eq!(
        enrollment(&app, id).await["line"],
        shown["line"],
        "the key is kept"
    );

    // Nothing connects before the host key is pinned.
    let (status, error) = post(&app, id, "ssh/detect", None).await;
    assert_eq!(
        (status, error["code"].as_str()),
        (StatusCode::CONFLICT, Some("host_key_not_pinned"))
    );

    let (status, error) = post(
        &app,
        id,
        "ssh/pin",
        Some(json!({ "fingerprint": "SHA256:x" })),
    )
    .await;
    assert_eq!(
        (status, error["code"].as_str()),
        (StatusCode::CONFLICT, Some("nothing_offered"))
    );
    let (_, scanned) = post(&app, id, "ssh/scan", None).await;
    assert_eq!(scanned["state"], "needs_host_key");
    let (status, error) = post(
        &app,
        id,
        "ssh/pin",
        Some(json!({ "fingerprint": "SHA256:x" })),
    )
    .await;
    assert_eq!(
        (status, error["code"].as_str()),
        (StatusCode::CONFLICT, Some("fingerprint_mismatch"))
    );
    pin(&app, id, &sshd).await;
    assert_eq!(enrollment(&app, id).await["state"], "needs_key");

    let (status, error) = post(&app, id, "ssh/detect", None).await;
    assert_eq!(
        (status, error["code"].as_str()),
        (StatusCode::CONFLICT, Some("key_refused")),
        "{error}"
    );

    install(&sshd, &shown);
    assert_eq!(lines(&sshd), [line]);
    let (status, detected) = post(&app, id, "ssh/detect", None).await;
    assert_eq!(status, StatusCode::OK, "{detected}");
    assert_eq!(detected["state"], "ready");
    let capabilities = &detected["capabilities"];
    assert_eq!(capabilities["os"], std::env::consts::OS);
    assert_eq!(capabilities["user"], whoami());
    assert!(capabilities["detected_at"].is_i64());

    let (_, listed) = app.json(Method::GET, "/api/machines", None).await;
    assert_eq!(listed[0]["ssh"]["state"], "ready");
    assert_eq!(listed[0]["ssh"]["capabilities"], *capabilities);

    // Every command was a fixed script, its values quoted on the command line.
    for command in sshd.commands.lock().unwrap().iter() {
        assert!(
            command == "/bin/sh -s --" || command.starts_with("/bin/sh -s -- '"),
            "{command}"
        );
    }
}

fn whoami() -> String {
    let output = std::process::Command::new("id")
        .arg("-un")
        .output()
        .unwrap();
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

#[tokio::test]
async fn a_changed_host_key_blocks_the_machine_until_pinned_again() {
    let app = start().await;
    let sshd = TestSshd::start("changed-api").await;
    let id = ready_machine(&app, &sshd).await;
    let commands_before = sshd.commands.lock().unwrap().len();

    sshd.change_host_key(keys::generate());
    let (status, error) = post(&app, id, "ssh/detect", None).await;
    assert_eq!(
        (status, error["code"].as_str()),
        (StatusCode::CONFLICT, Some("host_key_changed")),
        "{error}"
    );
    let new_fingerprint = keys::fingerprint(&sshd.host_key());
    assert!(error["error"].as_str().unwrap().contains(&new_fingerprint));
    assert_eq!(
        sshd.commands.lock().unwrap().len(),
        commands_before,
        "nothing ran"
    );

    let shown = enrollment(&app, id).await;
    assert_eq!(shown["state"], "host_key_changed");
    assert_eq!(shown["host_key"]["offered"], new_fingerprint);
    for action in ["ssh/detect", "ssh/rotate", "sleep"] {
        let (status, error) = post(&app, id, action, None).await;
        assert_eq!(status, StatusCode::CONFLICT, "{action}: {error}");
    }

    pin(&app, id, &sshd).await;
    let (status, detected) = post(&app, id, "ssh/detect", None).await;
    assert_eq!(
        (status, &detected["state"]),
        (StatusCode::OK, &json!("ready")),
        "{detected}"
    );
}

#[tokio::test]
async fn rotation_leaves_only_the_new_line() {
    let app = start().await;
    let sshd = TestSshd::start("rotate").await;
    let id = ready_machine(&app, &sshd).await;
    sshd.authorize(
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOwnUsersOwnKeyStaysPutxxxxxxxxxxxxxxxxxxxx me@laptop",
    );
    let old_line = enrollment(&app, id).await["line"]
        .as_str()
        .unwrap()
        .to_string();

    let (status, rotation) = post(&app, id, "ssh/rotate", None).await;
    assert_eq!(status, StatusCode::OK, "{rotation}");
    assert_eq!(rotation, json!({ "removed_lines": 1, "warning": null }));

    let shown = enrollment(&app, id).await;
    let new_line = shown["line"].as_str().unwrap();
    assert_ne!(new_line, old_line);
    assert_eq!(
        lines(&sshd),
        [lines(&sshd)[0].clone(), new_line.to_string()]
    );
    assert!(
        lines(&sshd)[0].ends_with("me@laptop"),
        "the user's own line stays"
    );
    assert_eq!(shown["state"], "ready");
    let (status, _) = post(&app, id, "ssh/detect", None).await;
    assert_eq!(status, StatusCode::OK, "the new key works");
    assert!(
        app.db
            .machine_key(id, KeyRole::Next)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn a_failed_rotation_keeps_the_old_key() {
    let app = start().await;
    let sshd = TestSshd::start("rotate-fail").await;
    let id = ready_machine(&app, &sshd).await;
    let before = lines(&sshd);

    // The machine takes no new keys: its file is a symbolic link.
    let file = sshd.authorized_keys_path();
    std::fs::rename(&file, sshd.home.join("real_keys")).unwrap();
    std::os::unix::fs::symlink(sshd.home.join("real_keys"), &file).unwrap();
    let (status, error) = post(&app, id, "ssh/rotate", None).await;
    assert_eq!(
        (status, error["code"].as_str()),
        (StatusCode::BAD_GATEWAY, Some("remote_command")),
        "{error}"
    );
    assert!(
        error["error"].as_str().unwrap().contains("symbolic link"),
        "{error}"
    );
    assert_eq!(lines(&sshd), before);
    assert!(
        app.db
            .machine_key(id, KeyRole::Next)
            .await
            .unwrap()
            .is_none()
    );
    let (status, _) = post(&app, id, "ssh/detect", None).await;
    assert_eq!(status, StatusCode::OK, "the old key still works");
}

#[tokio::test]
async fn an_interrupted_rotation_is_finished_on_the_next_connection() {
    let app = start().await;
    let sshd = TestSshd::start("rotate-resume").await;
    let id = ready_machine(&app, &sshd).await;

    // As if the gateway stopped right after the old line was removed.
    let next = app.db.create_next_key(id).await.unwrap();
    let gateway_id = app.db.gateway_id().await.unwrap();
    let next_line =
        keys::authorized_keys_line(&next.public, "127.0.0.1".parse().unwrap(), &gateway_id, id);
    std::fs::write(sshd.authorized_keys_path(), format!("{next_line}\n")).unwrap();

    let (status, detected) = post(&app, id, "ssh/detect", None).await;
    assert_eq!(status, StatusCode::OK, "{detected}");
    let active = app
        .db
        .machine_key(id, KeyRole::Active)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(keys::key_blob(&active.public), keys::key_blob(&next.public));
    assert!(
        app.db
            .machine_key(id, KeyRole::Next)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn after_a_reset_the_new_line_replaces_the_old_one() {
    let app = start().await;
    let sshd = TestSshd::start("reset").await;
    let id = ready_machine(&app, &sshd).await;
    let old_line = lines(&sshd)[0].clone();

    let (status, reset) = post(&app, id, "ssh/reset", None).await;
    assert_eq!(status, StatusCode::OK, "{reset}");
    assert_eq!(reset["state"], "needs_key");
    assert_eq!(reset["key_verified_at"], Value::Null);
    install(&sshd, &reset);
    assert_eq!(lines(&sshd).len(), 2);

    let (status, detected) = post(&app, id, "ssh/detect", None).await;
    assert_eq!(
        (status, &detected["state"]),
        (StatusCode::OK, &json!("ready")),
        "{detected}"
    );
    assert_eq!(
        lines(&sshd),
        [reset["line"].as_str().unwrap()],
        "the old line is gone"
    );
    assert!(!lines(&sshd).contains(&old_line));
}

#[tokio::test]
async fn sleep_uses_what_detection_found() {
    let app = start().await;
    let sshd = TestSshd::start("sleep").await;
    let id = machine_for(&app, &sshd).await;
    pin(&app, id, &sshd).await;
    install(&sshd, &enrollment(&app, id).await);

    let (status, error) = post(&app, id, "sleep", None).await;
    assert_eq!(
        (status, error["code"].as_str()),
        (StatusCode::CONFLICT, Some("unsupported")),
        "{error}"
    );

    // A Linux machine whose sudoers allows `systemctl suspend`. The sudo
    // stand-in is in the user's PATH; detection intentionally prefers the
    // system `systemctl` binary over one supplied in that path.
    let bin = sshd.home.join(".local/bin");
    std::fs::create_dir_all(&bin).unwrap();
    let log = sshd.home.join("calls");
    let fake = |name: &str| {
        let path = bin.join(name);
        std::fs::write(
            &path,
            format!("#!/bin/sh\necho \"{name} $*\" >> '{}'\n", log.display()),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        path
    };
    let sudo = fake("sudo");
    let (status, detected) = post(&app, id, "ssh/detect", None).await;
    assert_eq!(status, StatusCode::OK, "{detected}");
    if std::env::consts::OS != "linux" {
        return;
    }
    assert_eq!(
        detected["capabilities"]["sleep"],
        json!({ "method": "sudo_systemctl", "sudo": sudo, "systemctl": "/usr/bin/systemctl" })
    );
    std::fs::remove_file(&log).unwrap();

    let (status, body) = post(&app, id, "sleep", None).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        "sudo -n /usr/bin/systemctl suspend\n"
    );
}

#[tokio::test]
async fn deleting_a_machine_can_remove_its_line() {
    let app = start().await;
    let sshd = TestSshd::start("unenroll").await;
    let id = ready_machine(&app, &sshd).await;
    sshd.authorize(
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOwnUsersOwnKeyStaysPutxxxxxxxxxxxxxxxxxxxx me@laptop",
    );
    let path = format!("/api/machines/{id}?remove_line=true");

    let (status, error) = app
        .json(Method::DELETE, "/api/machines/1?remove_line=maybe", None)
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");

    let (status, _) = app.json(Method::DELETE, &path, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(lines(&sshd).len(), 1);
    assert!(lines(&sshd)[0].ends_with("me@laptop"));
    let (status, _) = app
        .json(Method::GET, &format!("/api/machines/{id}"), None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_machine_that_cannot_be_reached_is_not_deleted_with_its_line() {
    let app = start().await;
    let sshd = TestSshd::start("unenroll-down").await;
    let id = ready_machine(&app, &sshd).await;
    sshd.stop().await;

    let (status, error) = app
        .json(
            Method::DELETE,
            &format!("/api/machines/{id}?remove_line=true"),
            None,
        )
        .await;
    assert_eq!(
        (status, error["code"].as_str()),
        (StatusCode::BAD_GATEWAY, Some("unreachable")),
        "{error}"
    );
    let (status, _) = app
        .json(Method::GET, &format!("/api/machines/{id}"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "still there");
    let (status, _) = app
        .json(Method::DELETE, &format!("/api/machines/{id}"), None)
        .await;
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "deleting without the line still works"
    );
}

/// Makes `brew` on the "machine" a script of ours, as if detection had
/// found it there: the host running the test may have a real Homebrew.
async fn fake_brew(app: &common::TestApp, sshd: &TestSshd, id: i64, body: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    let path = sshd.home.join("fake-brew");
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = path.to_str().unwrap().to_string();
    let mut capabilities = app.db.capabilities(id).await.unwrap().unwrap().capabilities;
    capabilities.tools.brew = Some(Tool {
        path: path.clone(),
        version: Some("Homebrew 5.0.0".into()),
    });
    app.db.store_capabilities(id, &capabilities).await.unwrap();
    path
}

async fn wait_install_until(
    app: &common::TestApp,
    id: i64,
    mut ready: impl FnMut(&Value) -> bool,
) -> Value {
    for _ in 0..200 {
        let (status, install) = app
            .json(
                Method::GET,
                &format!("/api/machines/{id}/ssh/install-tmux"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{install}");
        if ready(&install) {
            return install;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for tmux install state on machine {id}");
}

#[tokio::test]
async fn tmux_is_installed_with_the_machines_homebrew() {
    let app = start().await;
    let sshd = TestSshd::start("install-tmux").await;

    // Not before detection, and not without Homebrew.
    let id = machine_for(&app, &sshd).await;
    let (status, initial_log) = app
        .json(
            Method::GET,
            &format!("/api/machines/{id}/ssh/install-tmux"),
            None,
        )
        .await;
    assert_eq!((status, initial_log), (StatusCode::OK, Value::Null));

    let (status, error) = post(&app, id, "ssh/install-tmux", None).await;
    assert_eq!(
        (status, error["code"].as_str()),
        (StatusCode::CONFLICT, Some("unsupported")),
        "{error}"
    );
    pin(&app, id, &sshd).await;
    install(&sshd, &enrollment(&app, id).await);
    let (status, _) = post(&app, id, "ssh/detect", None).await;
    assert_eq!(status, StatusCode::OK);
    let mut capabilities = app.db.capabilities(id).await.unwrap().unwrap().capabilities;
    capabilities.tools.brew = None;
    app.db.store_capabilities(id, &capabilities).await.unwrap();
    let (status, error) = post(&app, id, "ssh/install-tmux", None).await;
    assert_eq!(
        (status, error["code"].as_str()),
        (StatusCode::CONFLICT, Some("unsupported")),
        "{error}"
    );
    assert!(
        error["error"]
            .as_str()
            .unwrap()
            .contains("Homebrew was not found"),
        "{error}"
    );

    // Homebrew fails: the log captures its output and its error line comes back.
    fake_brew(
        &app,
        &sshd,
        id,
        "echo '==> Fetching tmux' >&2\necho 'Error: Permission denied @ rb_sysopen' >&2\nexit 1",
    )
    .await;
    let (status, started) = post(&app, id, "ssh/install-tmux", None).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{started}");
    assert_eq!(started["state"], "running");
    let failed = wait_install_until(&app, id, |install| install["state"] != "running").await;
    assert_eq!(failed["state"], "failed", "{failed}");
    assert!(
        failed["error"]
            .as_str()
            .unwrap()
            .starts_with("brew install tmux failed: Error: Permission denied @ rb_sysopen."),
        "{failed}"
    );
    assert!(
        failed["log"]
            .as_str()
            .unwrap()
            .contains("==> Fetching tmux\nError: Permission denied @ rb_sysopen"),
        "{failed}"
    );
    assert!(failed["finished_at"].is_i64());

    // Live streaming while running, deduplicated POST, then detection after it finishes.
    let gate = sshd.home.join("release-brew");
    let brew = fake_brew(
        &app,
        &sshd,
        id,
        &format!(
            "echo '==> Fetching tmux'\n\
             while [ ! -f '{}' ]; do sleep 0.05; done\n\
             echo '==> Pouring tmux'\n\
             printf '%s|%s|%s\\n' \"$*\" \"$NONINTERACTIVE\" \"$HOMEBREW_NO_ENV_HINTS\" > \"$HOME/brew-ran\"",
            gate.display()
        ),
    )
    .await;
    let detected_before = app.db.capabilities(id).await.unwrap().unwrap().detected_at;
    let (status, started) = post(&app, id, "ssh/install-tmux", None).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{started}");
    assert_eq!(started["state"], "running");

    // Output streams into the log while the command is still running.
    let live = wait_install_until(&app, id, |install| {
        install["log"]
            .as_str()
            .is_some_and(|log| log.contains("==> Fetching tmux"))
    })
    .await;
    assert_eq!(live["state"], "running", "{live}");

    // The machine summary reports the running install, and a second POST does not start another.
    let (status, machine_live) = app
        .json(Method::GET, &format!("/api/machines/{id}"), None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(machine_live["ssh"]["tmux_install"], "running");

    let (status, second) = post(&app, id, "ssh/install-tmux", None).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{second}");
    assert_eq!(second["started_at"], started["started_at"]);

    // Let fake brew finish and wait for detection to complete.
    std::fs::write(&gate, "go").unwrap();
    let done = wait_install_until(&app, id, |install| install["state"] != "running").await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(done["error"], Value::Null);
    assert!(done["finished_at"].is_i64());
    let log = done["log"].as_str().unwrap();
    assert!(log.contains("==> Fetching tmux"), "{log}");
    assert!(log.contains("==> Pouring tmux"), "{log}");
    assert!(log.contains("==> Detecting installed tools..."), "{log}");

    let (status, machine) = app
        .json(Method::GET, &format!("/api/machines/{id}"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{machine}");
    assert_eq!(machine["id"], id);
    assert_eq!(machine["ssh"]["state"], "ready");
    assert_eq!(machine["ssh"]["tmux_install"], "succeeded");
    assert!(
        machine["ssh"]["capabilities"]["detected_at"]
            .as_i64()
            .unwrap()
            >= detected_before
    );
    assert_eq!(
        std::fs::read_to_string(sshd.home.join("brew-ran")).unwrap(),
        "install tmux|1|1\n"
    );
    let commands = sshd.commands.lock().unwrap().clone();
    assert!(
        commands.contains(&format!(
            "/usr/bin/env NONINTERACTIVE=1 HOMEBREW_NO_ENV_HINTS=1 HOMEBREW_NO_COLOR=1 '{brew}' install tmux"
        )),
        "{commands:?}"
    );
    // Detection ran after it: the last command is its script.
    assert_eq!(commands.last().map(String::as_str), Some("/bin/sh -s --"));
}

#[tokio::test]
async fn check_now_detects_again_once_ssh_is_ready() {
    let app = start().await;
    let sshd = TestSshd::start("check-detects").await;

    // Before SSH is set up, it only probes: nothing logs in.
    let id = machine_for(&app, &sshd).await;
    let (status, checked) = post(&app, id, "check", None).await;
    assert_eq!(status, StatusCode::OK, "{checked}");
    assert_eq!(checked["status"]["state"], "online");
    assert_eq!(checked["ssh"]["capabilities"], Value::Null);
    assert!(sshd.commands.lock().unwrap().is_empty());

    // Once it is ready, what detection stored is replaced.
    pin(&app, id, &sshd).await;
    install(&sshd, &enrollment(&app, id).await);
    let (status, _) = post(&app, id, "ssh/detect", None).await;
    assert_eq!(status, StatusCode::OK);
    let mut capabilities = app.db.capabilities(id).await.unwrap().unwrap().capabilities;
    capabilities.os_name = Some("stale".into());
    app.db.store_capabilities(id, &capabilities).await.unwrap();
    let commands_before = sshd.commands.lock().unwrap().len();
    let (status, checked) = post(&app, id, "check", None).await;
    assert_eq!(status, StatusCode::OK, "{checked}");
    assert_eq!(checked["status"]["state"], "online");
    assert_ne!(
        checked["ssh"]["capabilities"]["os_name"], "stale",
        "{checked}"
    );
    assert_eq!(
        sshd.commands.lock().unwrap()[commands_before..]
            .last()
            .map(String::as_str),
        Some("/bin/sh -s --")
    );

    // A machine that does not answer is not logged in to: only probed.
    sshd.stop().await;
    let (status, checked) = post(&app, id, "check", None).await;
    assert_eq!(status, StatusCode::OK, "{checked}");
    assert_ne!(checked["status"]["state"], "online");
}

/// A real SSH password exchange, fixed script and second key-only connection
/// through the same HTTP endpoint as the UI. No password crosses host-key
/// verification, authentication, target or TOTP boundaries.
#[tokio::test]
async fn password_setup_is_pinned_explicit_and_key_only_afterwards() {
    use common::sshd::{TEST_PASSWORD, USER};
    use std::sync::atomic::Ordering;
    let app = start().await;
    let sshd = TestSshd::start_with("automatic-ssh", "/bin/sh", true).await;
    let id = machine_for(&app, &sshd).await;
    let fingerprint = keys::fingerprint(&sshd.host_key());
    let payload = |fingerprint: &str, password: &str, code: String| {
        json!({
            "user": USER, "host": "127.0.0.1", "port": sshd.port, "fingerprint": fingerprint,
            "password": password, "windows": false, "code": code
        })
    };
    let count = || sshd.password_attempts.load(Ordering::SeqCst);
    let endpoint = app.url(&format!("/api/machines/{id}/ssh/enroll"));
    let anonymous = common::anonymous_client()
        .post(&endpoint)
        .header(reqwest::header::ORIGIN, app.origin())
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(payload(&fingerprint, TEST_PASSWORD, app.fresh_code()).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
    let cross_origin = app
        .client
        .post(&endpoint)
        .header(reqwest::header::ORIGIN, "https://not-the-gateway.example")
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(payload(&fingerprint, TEST_PASSWORD, app.fresh_code()).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(cross_origin.status(), StatusCode::FORBIDDEN);
    assert_eq!(count(), 0);

    let (status, _) = post(
        &app,
        id,
        "ssh/enroll",
        Some(payload(&fingerprint, TEST_PASSWORD, app.fresh_code())),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(count(), 0);
    pin(&app, id, &sshd).await;
    let (status, _) = post(
        &app,
        id,
        "ssh/enroll",
        Some(payload("SHA256:wrong", TEST_PASSWORD, app.fresh_code())),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(count(), 0);
    let mut wrong_target = payload(&fingerprint, TEST_PASSWORD, app.fresh_code());
    wrong_target["user"] = json!("another-user");
    let (status, _) = post(&app, id, "ssh/enroll", Some(wrong_target)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(count(), 0);
    let (status, _) = post(
        &app,
        id,
        "ssh/enroll",
        Some(payload(&fingerprint, TEST_PASSWORD, "invalid".into())),
    )
    .await;
    assert_ne!(status, StatusCode::OK);
    assert_eq!(count(), 0);
    let (status, rejected) = post(
        &app,
        id,
        "ssh/enroll",
        Some(payload(&fingerprint, "wrong", app.fresh_code())),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(rejected["code"], "password_refused");
    assert_eq!(count(), 1);
    assert!(!sshd.authorized_keys_path().exists());
    // An attacker presenting a different host key receives no password.
    sshd.change_host_key(keys::generate());
    let (status, changed) = post(
        &app,
        id,
        "ssh/enroll",
        Some(payload(&fingerprint, TEST_PASSWORD, app.fresh_code())),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(changed["code"], "host_key_changed");
    assert_eq!(count(), 1);
    assert!(sshd.commands.lock().unwrap().is_empty());
    pin(&app, id, &sshd).await;
    let fingerprint = keys::fingerprint(&sshd.host_key());
    let other = keys::authorized_keys_line(
        keys::generate().public_key(),
        "127.0.0.1".parse().unwrap(),
        "aabbccddeeff",
        123,
    );
    sshd.authorize(&other);
    let expected = enrollment(&app, id).await["line"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, result) = post(
        &app,
        id,
        "ssh/enroll",
        Some(payload(&fingerprint, TEST_PASSWORD, app.fresh_code())),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["state"], "ready");
    assert!(!result.to_string().contains(TEST_PASSWORD));
    assert_eq!(lines(&sshd), [other.clone(), expected.clone()]);
    assert_eq!(count(), 2);
    // Retrying explicitly is idempotent; no duplicate line is added.
    let (status, result) = post(
        &app,
        id,
        "ssh/enroll",
        Some(payload(&fingerprint, TEST_PASSWORD, app.fresh_code())),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(lines(&sshd), [other, expected]);
    assert_eq!(count(), 3);
    let (status, detected) = post(&app, id, "ssh/detect", None).await;
    assert_eq!(status, StatusCode::OK, "{detected}");
    assert_eq!(detected["capabilities"]["shell"], "/bin/sh");
    assert_eq!(count(), 3, "detect never uses password");
    assert!(
        sshd.commands
            .lock()
            .unwrap()
            .iter()
            .all(|command| !command.contains(TEST_PASSWORD))
    );
}

#[tokio::test]
async fn password_setup_and_detection_work_with_fish_login() {
    use common::sshd::{TEST_PASSWORD, USER};
    use std::sync::atomic::Ordering;
    let output = std::process::Command::new("which")
        .arg("fish")
        .output()
        .unwrap();
    if !output.status.success() {
        eprintln!("Fish is not installed; CI installs it.");
        return;
    }
    let shell = String::from_utf8(output.stdout).unwrap().trim().to_string();
    let app = start().await;
    let sshd = TestSshd::start_with("automatic-fish", &shell, true).await;
    let id = machine_for(&app, &sshd).await;
    pin(&app, id, &sshd).await;
    let (status, result) = post(
        &app,
        id,
        "ssh/enroll",
        Some(json!({
            "user": USER, "host": "127.0.0.1", "port": sshd.port,
            "fingerprint": keys::fingerprint(&sshd.host_key()),
            "password": TEST_PASSWORD, "windows": false, "code": app.fresh_code()
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["state"], "ready");
    let (status, detected) = post(&app, id, "ssh/detect", None).await;
    assert_eq!(status, StatusCode::OK, "{detected}");
    assert_eq!(detected["capabilities"]["shell"], shell);
    assert_eq!(sshd.password_attempts.load(Ordering::SeqCst), 1);
}
