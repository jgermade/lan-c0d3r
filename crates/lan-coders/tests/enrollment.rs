//! A machine's SSH set-up through the HTTP API, against a test SSH server:
//! enrollment, host key pinning, detection, rotation, a changed host key,
//! reset, sleep and unenrollment.

mod common;

use common::sshd::{TestSshd, USER};
use common::{TestApp, start};
use lan_coders::keys::{self, KeyRole};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

async fn machine_for(app: &TestApp, sshd: &TestSshd) -> i64 {
    let (status, created) = app
        .json(
            Method::POST,
            "/api/machines",
            Some(json!({ "name": "box", "host": "127.0.0.1", "ssh_port": sshd.port, "ssh_user": USER })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["ssh"]["state"], "needs_host_key");
    created["id"].as_i64().unwrap()
}

/// Runs the install command as the person would, on the "machine".
fn install(sshd: &TestSshd, enrollment: &Value) {
    let command = enrollment["install_command"].as_str().unwrap();
    let status = std::process::Command::new("sh")
        .arg("-c")
        .arg(command)
        .env("HOME", &sshd.home)
        .status()
        .unwrap();
    assert!(status.success());
}

async fn post(app: &TestApp, id: i64, action: &str, body: Option<Value>) -> (StatusCode, Value) {
    app.json(Method::POST, &format!("/api/machines/{id}/{action}"), body)
        .await
}

async fn enrollment(app: &TestApp, id: i64) -> Value {
    let (status, body) = app
        .json(Method::GET, &format!("/api/machines/{id}/ssh"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

/// Fetches and pins the host key, as the user does after comparing it.
async fn pin(app: &TestApp, id: i64, sshd: &TestSshd) {
    let (status, scanned) = post(app, id, "ssh/scan", None).await;
    assert_eq!(status, StatusCode::OK, "{scanned}");
    let fingerprint = scanned["host_key"]["offered"].clone();
    assert_eq!(fingerprint, keys::fingerprint(&sshd.host_key()));
    let (status, pinned) = post(
        app,
        id,
        "ssh/pin",
        Some(json!({ "fingerprint": fingerprint })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{pinned}");
    assert_eq!(pinned["host_key"]["pinned"], fingerprint);
    assert_eq!(pinned["host_key"]["offered"], Value::Null);
}

/// The lines in the machine's `authorized_keys`.
fn lines(sshd: &TestSshd) -> Vec<String> {
    sshd.authorized_keys().lines().map(str::to_string).collect()
}

async fn ready_machine(app: &TestApp, sshd: &TestSshd) -> i64 {
    let id = machine_for(app, sshd).await;
    pin(app, id, sshd).await;
    install(sshd, &enrollment(app, id).await);
    let (status, detected) = post(app, id, "ssh/detect", None).await;
    assert_eq!(status, StatusCode::OK, "{detected}");
    id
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
        line.starts_with("from=\"127.0.0.1\",restrict,pty ssh-ed25519 "),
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

    // A Linux machine whose sudoers allows `systemctl suspend`. These
    // stand-ins come first on the detection script's PATH.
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
    let (sudo, systemctl) = (fake("sudo"), fake("systemctl"));
    let (status, detected) = post(&app, id, "ssh/detect", None).await;
    assert_eq!(status, StatusCode::OK, "{detected}");
    if std::env::consts::OS != "linux" {
        return;
    }
    assert_eq!(
        detected["capabilities"]["sleep"],
        json!({ "method": "sudo_systemctl", "sudo": sudo, "systemctl": systemctl })
    );
    std::fs::remove_file(&log).unwrap();

    let (status, body) = post(&app, id, "sleep", None).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        format!("sudo -n {} suspend\n", systemctl.display())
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
    drop(sshd);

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
