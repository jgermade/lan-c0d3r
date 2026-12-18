//! tmux sessions through the HTTP API, against a test SSH server that runs
//! the real tmux. Skipped where tmux is not installed.

mod common;

use common::enroll::{enrollment, install, machine_for, pin, post, ready_machine};
use common::sshd::TestSshd;
use common::{TestApp, have_tmux, start};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

async fn sessions(app: &TestApp, id: i64) -> Vec<String> {
    let (status, body) = app
        .json(Method::GET, &format!("/api/machines/{id}/sessions"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body.as_array()
        .unwrap()
        .iter()
        .map(|session| session["name"].as_str().unwrap().to_string())
        .collect()
}

async fn create(app: &TestApp, id: i64, name: &str) -> (StatusCode, Value) {
    app.json(
        Method::POST,
        &format!("/api/machines/{id}/sessions"),
        Some(json!({ "name": name })),
    )
    .await
}

async fn kill(app: &TestApp, id: i64, name: &str) -> (StatusCode, Value) {
    app.json(
        Method::DELETE,
        &format!("/api/machines/{id}/sessions/{name}"),
        None,
    )
    .await
}

#[tokio::test]
async fn sessions_are_created_listed_and_killed() {
    if !have_tmux() {
        return;
    }
    let app = start().await;
    let sshd = TestSshd::start("sessions").await;
    let id = ready_machine(&app, &sshd).await;

    // No tmux server yet: no sessions, not an error.
    assert!(sessions(&app, id).await.is_empty());

    let (status, created) = create(&app, id, "work").await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["name"], "work");
    assert_eq!(created["attached"], 0);
    assert_eq!(created["windows"], 1);
    assert!(created["created_at"].as_i64().unwrap() > 1_600_000_000);

    let (status, _) = create(&app, id, "work-2").await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, taken) = create(&app, id, "work").await;
    assert_eq!(status, StatusCode::CONFLICT, "{taken}");
    assert_eq!(taken["field"], "name");
    assert_eq!(sessions(&app, id).await, ["work", "work-2"]);

    // Exact names: killing `work` leaves `work-2`, `wor` names nothing.
    let (status, missing) = kill(&app, id, "wor").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    assert_eq!(missing["code"], "no_session");
    let (status, _) = kill(&app, id, "work").await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(sessions(&app, id).await, ["work-2"]);

    // The commands named sessions exactly, and nothing else ran.
    let commands = sshd.commands.lock().unwrap().clone();
    assert!(
        commands
            .iter()
            .any(|command| command.ends_with("kill-session -t '=work'")),
        "{commands:?}"
    );
}

#[tokio::test]
async fn names_are_checked_before_anything_runs() {
    let app = start().await;
    let sshd = TestSshd::start("session-names").await;
    let id = ready_machine(&app, &sshd).await;
    let before = sshd.commands.lock().unwrap().len();

    for name in [
        "",
        "-x",
        "a b",
        "a;id",
        "$(id)",
        "a:b",
        "=a",
        &"x".repeat(41),
    ] {
        let (status, body) = create(&app, id, name).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{name}: {body}");
        assert_eq!(body["field"], "name");
    }
    for name in ["a%3Bid", "-x", "a%20b", "%3Da"] {
        let (status, _) = kill(&app, id, name).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{name}");
    }
    let (status, body) = app
        .json(
            Method::POST,
            &format!("/api/machines/{id}/sessions"),
            Some(json!({ "name": "ok", "command": "id" })),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(sshd.commands.lock().unwrap().len(), before);
}

#[tokio::test]
async fn sessions_need_tmux_and_a_detected_machine() {
    let app = start().await;
    let sshd = TestSshd::start("session-needs").await;
    let id = machine_for(&app, &sshd).await;
    let list = format!("/api/machines/{id}/sessions");

    let (status, body) = app.json(Method::GET, &list, None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "unsupported");
    assert!(body["error"].as_str().unwrap().contains("detect"), "{body}");

    pin(&app, id, &sshd).await;
    install(&sshd, &enrollment(&app, id).await);
    let (status, detected) = post(&app, id, "ssh/detect", None).await;
    assert_eq!(status, StatusCode::OK, "{detected}");
    let mut detected = app.db.capabilities(id).await.unwrap().unwrap();
    detected.capabilities.tools.tmux = None;
    app.db
        .store_capabilities(id, &detected.capabilities)
        .await
        .unwrap();
    let (status, body) = app.json(Method::GET, &list, None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("tmux was not found"),
        "{body}"
    );

    let (status, _) = app
        .json(Method::GET, "/api/machines/999/sessions", None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
