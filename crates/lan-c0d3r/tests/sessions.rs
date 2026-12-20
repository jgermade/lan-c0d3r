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

#[cfg(unix)]
#[tokio::test]
async fn session_files_over_sftp() {
    use std::{fs, os::unix::fs::symlink};
    if !have_tmux() || !std::path::Path::new("/usr/lib/openssh/sftp-server").exists() {
        return;
    }
    let app = start().await;
    let sshd = TestSshd::start("sftp").await;
    let id = ready_machine(&app, &sshd).await;
    assert_eq!(create(&app, id, "sh-main").await.0, StatusCode::CREATED);
    let dir = sshd.home.join("c0d3r");
    fs::write(dir.join("test.rs"), "original").unwrap();
    fs::write(dir.join("binary"), [0, 1]).unwrap();
    symlink("test.rs", dir.join("link")).unwrap();
    let files = |body| post(&app, id, "files", Some(body));
    let (status, home) = files(json!({"path":""})).await;
    assert_eq!(status, StatusCode::OK, "{home}");
    assert_eq!(home["root"], sshd.home.to_str().unwrap());
    let open = |path: &str| files(json!({"session":"sh-main","path":path}));
    let (status, listing) = open("").await;
    assert_eq!(status, StatusCode::OK, "{listing}");
    assert_eq!(listing["root"], dir.to_str().unwrap());
    assert_eq!(listing["entries"].as_array().unwrap().len(), 2);
    for name in ["binary", "link", "../test.rs", "missing"] {
        assert!(!open(name).await.0.is_success());
    }
    let (status, file) = open("test.rs").await;
    assert_eq!(status, StatusCode::OK, "{file}");
    assert_eq!(file["text"], "original");
    let mut save = json!({"session":"sh-main","root":file["root"],"path":"test.rs","save":{"text":"new","revision":file["revision"]}});
    use std::os::unix::fs::MetadataExt;
    let original = fs::metadata(dir.join("test.rs")).unwrap();
    let (status, result) = files(save.clone()).await;
    let replaced = fs::metadata(dir.join("test.rs")).unwrap();
    assert_ne!(original.ino(), replaced.ino(), "{result}");
    assert_eq!(original.mode(), replaced.mode());
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 3);
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(files(save.clone()).await.0, StatusCode::CONFLICT);
    save["save"]["revision"] = result["revision"].clone();
    save["root"] = home["root"].clone();
    assert_eq!(files(save.clone()).await.0, StatusCode::CONFLICT);
    save["session"] = Value::Null;
    save["path"] = json!("c0d3r/test.rs");
    assert_eq!(files(save).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(fs::read_to_string(dir.join("test.rs")).unwrap(), "new");
}
