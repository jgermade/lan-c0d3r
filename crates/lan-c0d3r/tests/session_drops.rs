//! Binary file staging via the real signed-in HTTP route and a pinned test
//! OpenSSH SFTP subsystem. No file browser write capability is added.
mod common;

use common::{TestApp, anonymous_client, enroll::ready_machine, sshd::TestSshd, start};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn url(id: i64, session: &str) -> String {
    format!("/api/machines/{id}/sessions/{session}/drop")
}

async fn upload(
    app: &TestApp,
    id: i64,
    session: &str,
    filename: &str,
    bytes: Vec<u8>,
) -> (StatusCode, Value) {
    common::read_json(
        app.request(Method::POST, &url(id, session))
            .header("Content-Type", "application/octet-stream")
            .header("X-Lan-C0d3r-Filename", filename)
            .body(bytes),
    )
    .await
}

#[tokio::test]
async fn unsafe_names_and_origins_are_rejected_before_remote_writes() {
    let app = start().await;
    let (status, machine) = app
        .json(
            Method::POST,
            "/api/machines",
            Some(json!({
                "name":"drop-policy","host":"127.0.0.1","ssh_user":"coder"
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{machine}");
    let id = machine["id"].as_i64().unwrap();
    let path = url(id, "missing");
    let anonymous = anonymous_client()
        .post(app.url(&path))
        .header("Origin", app.origin())
        .header("Content-Type", "application/octet-stream")
        .body(vec![1])
        .send()
        .await
        .unwrap();
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
    let cross_origin = app
        .client
        .post(app.url(&path))
        .header("Origin", "http://other.test")
        .header("Content-Type", "application/octet-stream")
        .body(vec![1])
        .send()
        .await
        .unwrap();
    assert_eq!(cross_origin.status(), StatusCode::FORBIDDEN);
    for filename in ["..%2Fsecret", "a%5Cb", "file%3Astream", "CON.txt", "%0A"] {
        let (status, _) = upload(&app, id, "missing", filename, vec![1]).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{filename}");
    }
    let (status, _) = upload(
        &app,
        id,
        "missing",
        "large.bin",
        vec![0; 32 * 1024 * 1024 + 1],
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
}

struct Fixture(PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        if let Some(dir) = self.0.parent() {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

fn staged(body: &Value) -> Fixture {
    let path = PathBuf::from(body["path"].as_str().unwrap());
    assert!(path.is_absolute());
    let parent = path.parent().unwrap();
    assert!(
        parent
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("lan-c0d3r-drop-")
    );
    assert_eq!(
        parent.parent().unwrap(),
        std::fs::canonicalize("/tmp").unwrap()
    );
    Fixture(path)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn staging_preserves_bytes_and_never_overwrites_a_previous_drop() {
    if !common::have_tmux() || !Path::new("/usr/lib/openssh/sftp-server").exists() {
        eprintln!("tmux/SFTP server unavailable: skipped");
        return;
    }
    let app = start().await;
    let sshd = TestSshd::start("drop-files").await;
    let id = ready_machine(&app, &sshd).await;
    let (status, body) = app
        .json(
            Method::POST,
            &format!("/api/machines/{id}/sessions"),
            Some(json!({"name":"work"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, _) = upload(&app, id, "not-found", "data.bin", vec![1]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let first_bytes: Vec<u8> = (0..100_001_u32).map(|i| (i % 256) as u8).collect();
    let (status, body) = upload(&app, id, "work", "a%20file.bin", first_bytes.clone()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let first = staged(&body);
    assert_eq!(first.0.file_name().unwrap(), "a file.bin");
    assert_eq!(body["size"], first_bytes.len());
    assert_eq!(std::fs::read(&first.0).unwrap(), first_bytes);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&first.0).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(first.0.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
    let (status, body) = upload(&app, id, "work", "a%20file.bin", vec![255, 0, 1]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let second = staged(&body);
    assert_ne!(first.0, second.0);
    assert_eq!(std::fs::read(&second.0).unwrap(), vec![255, 0, 1]);
    assert_eq!(std::fs::read(&first.0).unwrap(), first_bytes);
    let (status, list) = app
        .json(Method::GET, &format!("/api/machines/{id}/sessions"), None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        list.as_array()
            .unwrap()
            .iter()
            .any(|session| session["name"] == "work")
    );
}
