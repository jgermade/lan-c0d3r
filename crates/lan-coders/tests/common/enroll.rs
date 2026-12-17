//! Bringing a machine to "ready" through the HTTP API, against a test SSH
//! server: added, host key pinned, key line installed, detected.

use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

use super::TestApp;
use super::sshd::{TestSshd, USER};
use lan_coders::keys;

pub async fn machine_for(app: &TestApp, sshd: &TestSshd) -> i64 {
    machine_named(app, sshd, "box").await
}

pub async fn machine_named(app: &TestApp, sshd: &TestSshd, name: &str) -> i64 {
    let (status, created) = app
        .json(
            Method::POST,
            "/api/machines",
            Some(json!({ "name": name, "host": "127.0.0.1", "ssh_port": sshd.port, "ssh_user": USER })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["ssh"]["state"], "needs_host_key");
    created["id"].as_i64().unwrap()
}

/// Runs the install command as the person would, on the "machine".
pub fn install(sshd: &TestSshd, enrollment: &Value) {
    let command = enrollment["install_command"].as_str().unwrap();
    let status = std::process::Command::new("sh")
        .arg("-c")
        .arg(command)
        .env("HOME", &sshd.home)
        .status()
        .unwrap();
    assert!(status.success());
}

pub async fn post(
    app: &TestApp,
    id: i64,
    action: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    app.json(Method::POST, &format!("/api/machines/{id}/{action}"), body)
        .await
}

pub async fn enrollment(app: &TestApp, id: i64) -> Value {
    let (status, body) = app
        .json(Method::GET, &format!("/api/machines/{id}/ssh"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

/// Fetches and pins the host key, as the user does after comparing it.
pub async fn pin(app: &TestApp, id: i64, sshd: &TestSshd) {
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

pub async fn ready_machine(app: &TestApp, sshd: &TestSshd) -> i64 {
    ready_named(app, sshd, "box").await
}

pub async fn ready_named(app: &TestApp, sshd: &TestSshd, name: &str) -> i64 {
    let id = machine_named(app, sshd, name).await;
    pin(app, id, sshd).await;
    install(sshd, &enrollment(app, id).await);
    let (status, detected) = post(app, id, "ssh/detect", None).await;
    assert_eq!(status, StatusCode::OK, "{detected}");
    id
}
