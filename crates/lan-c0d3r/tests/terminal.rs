//! Browser terminals: a WebSocket bridged to `tmux attach` on a PTY, against
//! a test SSH server that runs the real tmux. Skipped where tmux is not
//! installed.
//!
//! The WebSocket client is tungstenite's blocking one, run with
//! `block_in_place` on a multi-threaded runtime.

mod common;

use std::net::TcpStream;
use std::time::{Duration, Instant};

use common::enroll::ready_machine;
use common::sshd::TestSshd;
use common::{TestApp, have_tmux, start};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use tokio::task::block_in_place;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::handshake::HandshakeError;
use tokio_tungstenite::tungstenite::http::{HeaderValue, header};
use tokio_tungstenite::tungstenite::{self, Message, WebSocket};

const WAIT: Duration = Duration::from_secs(10);

struct Ws {
    socket: WebSocket<TcpStream>,
    /// Everything the terminal printed so far.
    output: String,
}

fn connect_with(app: &TestApp, path: &str, origin: Option<&str>) -> Result<Ws, tungstenite::Error> {
    let stream = TcpStream::connect(app.address).unwrap();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    let mut request = format!("ws://{}{path}", app.address)
        .into_client_request()
        .unwrap();
    if let Some(origin) = origin {
        request
            .headers_mut()
            .insert(header::ORIGIN, HeaderValue::from_str(origin).unwrap());
    }
    if app.cookie.is_some() {
        request.headers_mut().insert(
            header::COOKIE,
            HeaderValue::from_str(&app.cookie_header()).unwrap(),
        );
    }
    let handshake = block_in_place(|| {
        tungstenite::client(request, stream).map_err(|error| match error {
            HandshakeError::Failure(error) => error,
            HandshakeError::Interrupted(_) => unreachable!("the stream blocks"),
        })
    });
    handshake.map(|(socket, _)| Ws {
        socket,
        output: String::new(),
    })
}

fn attach_path(id: i64, name: &str) -> String {
    format!("/api/machines/{id}/sessions/{name}/attach?cols=100&rows=30")
}

/// Attaches, and waits for `ready`.
fn attach(app: &TestApp, id: i64, name: &str) -> Ws {
    let mut ws = connect_with(app, &attach_path(id, name), Some(&app.origin())).unwrap();
    assert_eq!(ws.json()["type"], "ready");
    ws
}

impl Ws {
    fn read(&mut self) -> Message {
        block_in_place(|| self.socket.read()).expect("a message in time")
    }

    /// The next JSON message, keeping the terminal output read on the way.
    fn json(&mut self) -> Value {
        loop {
            match self.read() {
                Message::Text(text) => return serde_json::from_str(text.as_str()).unwrap(),
                Message::Binary(data) => self.output.push_str(&String::from_utf8_lossy(&data)),
                _ => {}
            }
        }
    }

    /// Reads until the terminal has printed `needle`.
    fn wait_for(&mut self, needle: &str) {
        let started = Instant::now();
        while !self.output.contains(needle) {
            assert!(
                started.elapsed() < WAIT,
                "{needle:?} never came: {:?}",
                self.output
            );
            match self.read() {
                Message::Binary(data) => self.output.push_str(&String::from_utf8_lossy(&data)),
                Message::Text(text) => panic!(
                    "unexpected {text} while waiting for {needle:?}: {:?}",
                    self.output
                ),
                _ => {}
            }
        }
    }

    fn type_in(&mut self, keys: &str) {
        block_in_place(|| self.socket.send(Message::binary(keys.as_bytes().to_vec()))).unwrap();
    }

    fn control(&mut self, value: Value) {
        block_in_place(|| self.socket.send(Message::text(value.to_string()))).unwrap();
    }

    fn close(mut self) {
        let _ = block_in_place(|| self.socket.close(None));
        let _ = block_in_place(|| self.socket.flush());
    }
}

async fn create(app: &TestApp, id: i64, name: &str) {
    let (status, body) = app
        .json(
            Method::POST,
            &format!("/api/machines/{id}/sessions"),
            Some(json!({ "name": name })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

/// Waits until the session has `attached` clients.
async fn wait_attached(app: &TestApp, id: i64, name: &str, attached: u64) {
    let started = Instant::now();
    loop {
        let (status, sessions) = app
            .json(Method::GET, &format!("/api/machines/{id}/sessions"), None)
            .await;
        assert_eq!(status, StatusCode::OK, "{sessions}");
        let now = sessions
            .as_array()
            .unwrap()
            .iter()
            .find(|session| session["name"] == name)
            .map(|session| session["attached"].as_u64().unwrap());
        if now == Some(attached) {
            return;
        }
        assert!(
            started.elapsed() < WAIT,
            "{name} has {now:?} clients, not {attached}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn ready(name: &str) -> Option<(TestApp, TestSshd, i64)> {
    if !have_tmux() {
        return None;
    }
    let app = start().await;
    let sshd = TestSshd::start(name).await;
    let id = ready_machine(&app, &sshd).await;
    create(&app, id, "work").await;
    Some((app, sshd, id))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_session_outlives_the_browser_and_can_be_attached_again() {
    let Some((app, sshd, id)) = ready("term-reattach").await else {
        return;
    };
    let mut ws = attach(&app, id, "work");
    assert!(
        sshd.sizes
            .lock()
            .unwrap()
            .contains(&("xterm-256color".into(), 100, 30)),
        "{:?}",
        sshd.sizes.lock().unwrap()
    );
    ws.type_in("echo first-$((6*7))\r");
    ws.wait_for("first-42");
    // tmux keeps a line for its status bar.
    ws.type_in("stty size\r");
    ws.wait_for("29 100");
    wait_attached(&app, id, "work", 1).await;

    ws.close();
    wait_attached(&app, id, "work", 0).await;

    let mut ws = attach(&app, id, "work");
    // What the shell printed before is still on the screen.
    ws.wait_for("first-42");
    ws.type_in("echo again-$((1+1))\r");
    ws.wait_for("again-2");
    ws.close();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_browsers_share_a_session() {
    let Some((app, _sshd, id)) = ready("term-shared").await else {
        return;
    };
    let mut first = attach(&app, id, "work");
    let mut second = attach(&app, id, "work");
    wait_attached(&app, id, "work", 2).await;

    first.type_in("echo shared-$((40+2))\r");
    first.wait_for("shared-42");
    second.wait_for("shared-42");
    second.type_in("echo back-$((2*3))\r");
    second.wait_for("back-6");
    first.wait_for("back-6");

    first.close();
    wait_attached(&app, id, "work", 1).await;
    second.close();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn terminals_report_detaching_and_the_end_of_the_session() {
    let Some((app, _sshd, id)) = ready("term-exit").await else {
        return;
    };
    // tmux's own detach key, C-b d: the session goes on.
    let mut ws = attach(&app, id, "work");
    ws.type_in("\u{2}d");
    let exit = ws.json();
    assert_eq!(exit["type"], "exit", "{exit}");
    assert_eq!(exit["ended"], false, "{exit}");

    // Killing the session ends the terminals attached to it.
    let mut ws = attach(&app, id, "work");
    let (status, _) = app
        .json(
            Method::DELETE,
            &format!("/api/machines/{id}/sessions/work"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let exit = ws.json();
    assert_eq!(exit["type"], "exit", "{exit}");
    assert_eq!(exit["ended"], true, "{exit}");

    // And a session that is not there cannot be attached.
    let mut ws = connect_with(&app, &attach_path(id, "work"), Some(&app.origin())).unwrap();
    let error = ws.json();
    assert_eq!(error["type"], "error", "{error}");
    assert_eq!(error["code"], "no_session", "{error}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn resizes_reach_the_machine_and_bad_messages_end_the_terminal() {
    let Some((app, sshd, id)) = ready("term-resize").await else {
        return;
    };
    let mut ws = attach(&app, id, "work");
    ws.control(json!({ "type": "resize", "cols": 120, "rows": 40 }));
    let started = Instant::now();
    while !sshd
        .sizes
        .lock()
        .unwrap()
        .contains(&("xterm-256color".into(), 120, 40))
    {
        assert!(started.elapsed() < WAIT, "{:?}", sshd.sizes.lock().unwrap());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    ws.control(json!({ "type": "resize", "cols": 0, "rows": 40 }));
    let error = ws.json();
    assert_eq!(error["type"], "error", "{error}");
    assert_eq!(error["code"], "bad_message", "{error}");
    wait_attached(&app, id, "work", 0).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn history_is_read_in_pieces_while_the_terminal_goes_on() {
    let Some((app, _sshd, id)) = ready("history").await else {
        return;
    };
    let mut ws = attach(&app, id, "work");
    ws.type_in("PS1='$ '; seq 1 3000; echo do'ne'\n");
    ws.wait_for("done");
    ws.control(json!({ "type": "history", "id": 7, "col": 5, "row": 5, "count": 60 }));
    let trimmed = |rows: &Value| -> Vec<String> {
        let rows = rows.as_array().unwrap().iter();
        rows.map(|row| row.as_str().unwrap().trim_end().to_string())
            .collect()
    };
    let last = ws.json();
    assert_eq!(last["type"], "history", "{last}");
    assert_eq!(last["id"], 7);
    assert_eq!((&last["width"], &last["height"]), (&json!(100), &json!(29)));
    assert_eq!(last["rows"].as_array().unwrap().len(), 60);
    let from = last["from"].as_u64().unwrap();
    assert!(trimmed(&last["rows"]).contains(&"3000".to_string()));

    let anchor = &trimmed(&last["rows"])[0];
    ws.control(json!({
        "type": "history", "id": 8, "pane": last["pane"], "from": from - 10, "count": 10,
        "check": from, "checks": 1,
    }));
    let above = ws.json();
    assert_eq!(&trimmed(&above["checked"])[0], anchor);
    let next: u64 = anchor.parse().unwrap();
    assert_eq!(trimmed(&above["rows"])[9], (next - 1).to_string());

    // A pane that is not there is an error for the reader, not for the terminal.
    ws.control(json!({ "type": "history", "id": 9, "pane": "%999", "count": 10 }));
    let missing = ws.json();
    assert_eq!(
        (&missing["id"], &missing["code"]),
        (&json!(9), &json!("no_session"))
    );
    ws.type_in("echo still-he're'\n");
    ws.wait_for("still-here");

    ws.control(json!({ "type": "history", "id": 10, "count": 0 }));
    assert_eq!(ws.json()["code"], "bad_message");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attaching_is_checked_before_the_upgrade() {
    let app = start().await;
    let sshd = TestSshd::start("term-checks").await;
    let id = ready_machine(&app, &sshd).await;
    let refused = |path: &str, origin: Option<&str>| match connect_with(&app, path, origin) {
        Err(tungstenite::Error::Http(response)) => response.status().as_u16(),
        Err(error) => panic!("{path}: {error}"),
        Ok(_) => panic!("{path}: upgraded"),
    };
    let origin = app.origin();
    let path = attach_path(id, "work");

    // Upgrades need this server's own origin (invariant 7).
    assert_eq!(refused(&path, None), 403);
    assert_eq!(refused(&path, Some("http://evil.example")), 403);

    assert_eq!(refused(&attach_path(id, "a%3Bid"), Some(&origin)), 404);
    assert_eq!(refused(&attach_path(999, "work"), Some(&origin)), 404);
    for size in [
        "cols=0&rows=30",
        "cols=100&rows=501",
        "cols=100",
        "cols=x&rows=1",
    ] {
        let path = format!("/api/machines/{id}/sessions/work/attach?{size}");
        assert_eq!(refused(&path, Some(&origin)), 400, "{size}");
    }

    let direct = format!("/api/machines/{id}/host-shell?cols=80&rows=24");
    assert_eq!(refused(&direct, None), 403);
    let (status, remote) = app.json(Method::POST, "/api/machines",
        Some(json!({"name":"remote","host":"192.0.2.10","ssh_user":"coder","power_method":"none"}))).await;
    assert_eq!(status, StatusCode::CREATED, "{remote}");
    let other = format!("/api/machines/{}/host-shell?cols=80&rows=24", remote["id"]);
    assert_eq!(refused(&other, Some(&origin)), 404);

    // A plain request is not a terminal.
    let response = app.request(Method::GET, &path).send().await.unwrap();
    assert!(response.status().is_client_error(), "{}", response.status());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn revoking_a_device_closes_its_terminals() {
    let Some((app, _sshd, id)) = ready("term-revoke").await else {
        return;
    };
    let mut ws = attach(&app, id, "work");
    ws.type_in("echo before-$((2+2))\r");
    ws.wait_for("before-4");

    let device = app
        .auth
        .device(app.cookie.as_ref().unwrap())
        .await
        .unwrap()
        .unwrap();
    let (status, body) = app
        .json(
            Method::POST,
            &format!("/api/devices/{}/revoke", device.id),
            Some(json!({ "code": app.fresh_code() })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let error = ws.json();
    assert_eq!(error["type"], "error", "{error}");
    assert_eq!(error["code"], "signed_out", "{error}");

    // The session goes on; this device cannot attach again.
    match connect_with(&app, &attach_path(id, "work"), Some(&app.origin())) {
        Err(tungstenite::Error::Http(response)) => assert_eq!(response.status().as_u16(), 401),
        Err(error) => panic!("{error}"),
        Ok(_) => panic!("upgraded"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn direct_gateway_shell_uses_a_pty_without_tmux() {
    let app = start().await;
    let sshd = TestSshd::start("host-shell").await;
    let id = ready_machine(&app, &sshd).await;
    let path = format!("/api/machines/{id}/host-shell?cols=100&rows=30");
    let mut ws = connect_with(&app, &path, Some(&app.origin())).unwrap();
    assert_eq!(ws.json()["type"], "ready");
    ws.type_in("echo direct-$((6*7))\r");
    ws.wait_for("direct-42");
    ws.type_in("exit\r");
    assert_eq!(ws.json()["ended"], true);
}

#[tokio::test(flavor = "multi_thread")]
async fn corrupt_passkey_record_denies_host_shell_before_ssh() {
    let app = start().await;
    let sshd = TestSshd::start("passkey-denied").await;
    let id = ready_machine(&app, &sshd).await;
    app.db
        .set_setting("host_passkey", "{}".into())
        .await
        .unwrap();
    let path = format!("/api/machines/{id}/host-shell?cols=100&rows=30");
    let mut ws = connect_with(&app, &path, Some(&app.origin())).unwrap();
    assert_eq!(ws.json()["type"], "error");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_gateway_shell_requires_no_machine_and_bridges_resize_and_revocation() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut random = [0; 8];
    getrandom::fill(&mut random).unwrap();
    let path = std::env::temp_dir().join(format!(
        "c0d3r-local-{:016x}.sock",
        u64::from_le_bytes(random)
    ));
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    let app = common::start_with_host_socket(&path).await;
    let route = "/api/host/shell?cols=99&rows=31";
    assert!(
        matches!(connect_with(&app, route, None), Err(tungstenite::Error::Http(response)) if response.status().as_u16() == 403)
    );
    assert!(
        matches!(connect_with(&app, "/api/host/shell?cols=0&rows=31", Some(&app.origin())), Err(tungstenite::Error::Http(response)) if response.status().as_u16() == 400)
    );

    // Invalid passkey records must fail closed *before* opening the socket.
    app.db
        .set_setting("host_passkey", "{}".into())
        .await
        .unwrap();
    let mut refused = connect_with(&app, route, Some(&app.origin())).unwrap();
    assert_eq!(refused.json()["type"], "error");
    assert!(
        tokio::time::timeout(Duration::from_millis(100), listener.accept())
            .await
            .is_err()
    );
    app.db
        .call(|db| {
            db.execute("DELETE FROM settings WHERE name='host_passkey'", [])?;
            Ok::<_, lan_c0d3r::db::DbError>(())
        })
        .await
        .unwrap();

    let broker = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        assert_eq!(stream.read_u32_le().await.unwrap(), 0);
        assert_eq!(stream.read_u16_le().await.unwrap(), 99);
        assert_eq!(stream.read_u16_le().await.unwrap(), 31);
        stream.write_all(b"\x01local-ready-text").await.unwrap();
        assert_eq!(stream.read_u32_le().await.unwrap(), 4);
        let mut input = [0; 4];
        stream.read_exact(&mut input).await.unwrap();
        assert_eq!(&input, b"test");
        assert_eq!(stream.read_u32_le().await.unwrap(), 0);
        assert_eq!(stream.read_u16_le().await.unwrap(), 120);
        assert_eq!(stream.read_u16_le().await.unwrap(), 45);
        stream.write_all(b"local-resized").await.unwrap();
        assert_eq!(stream.read(&mut input).await.unwrap(), 0);
    });
    let mut ws = connect_with(&app, route, Some(&app.origin())).unwrap();
    assert_eq!(ws.json()["type"], "ready");
    ws.wait_for("local-ready-text");
    ws.type_in("test");
    ws.control(json!({"type":"resize","cols":120,"rows":45}));
    ws.wait_for("local-resized");

    let device = app
        .auth
        .device(app.cookie.as_ref().unwrap())
        .await
        .unwrap()
        .unwrap();
    let (status, body) = app
        .json(
            Method::POST,
            &format!("/api/devices/{}/revoke", device.id),
            Some(json!({"code":app.fresh_code()})),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert_eq!(ws.json()["code"], "signed_out");
    tokio::time::timeout(WAIT, broker).await.unwrap().unwrap();
    std::fs::remove_file(path).unwrap();
}
