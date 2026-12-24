//! Exercise the real read-only WebSocket endpoint on the authenticated LAN
//! listener. Every upgrade must pass the existing Host, Origin and TOTP gate.
mod common;

use common::{TestApp, start, start_unenrolled};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use std::net::TcpStream;
use std::time::Duration;
use tokio::task::block_in_place;
use tokio_tungstenite::tungstenite::{
    self, Message, WebSocket,
    client::IntoClientRequest,
    handshake::HandshakeError,
    http::{HeaderValue, header},
};

fn connect(
    app: &TestApp,
    origin: &str,
    cookie: bool,
) -> Result<WebSocket<TcpStream>, tungstenite::Error> {
    let stream = TcpStream::connect(app.address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(12)))
        .unwrap();
    let mut request = format!("ws://{}/api/events", app.address)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert(header::ORIGIN, HeaderValue::from_str(origin).unwrap());
    if cookie {
        request.headers_mut().insert(
            header::COOKIE,
            HeaderValue::from_str(&app.cookie_header()).unwrap(),
        );
    }
    block_in_place(|| {
        tungstenite::client(request, stream)
            .map(|(socket, _)| socket)
            .map_err(|error| match error {
                HandshakeError::Failure(error) => error,
                HandshakeError::Interrupted(_) => unreachable!("blocking stream"),
            })
    })
}

fn snapshot(ws: &mut WebSocket<TcpStream>) -> Value {
    block_in_place(|| {
        loop {
            if let Message::Text(frame) = ws.read().unwrap() {
                break serde_json::from_str(frame.as_str()).unwrap();
            }
        }
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn control_socket_checks_origin_and_auth_and_stops_on_revocation() {
    let unset = start_unenrolled().await;
    assert!(connect(&unset, &unset.origin(), false).is_err());
    let app = start().await;
    assert!(connect(&app, &app.origin(), false).is_err());
    assert!(connect(&app, "https://other.invalid", true).is_err());

    let mut ws = connect(&app, &app.origin(), true).unwrap();
    let frame = snapshot(&mut ws);
    assert_eq!(frame["type"], "snapshot");
    assert_eq!(frame["machines"], json!([]));
    let device = app
        .auth
        .device(app.cookie.as_ref().unwrap())
        .await
        .unwrap()
        .unwrap();
    app.auth.revoke(device.id).await.unwrap();
    assert_closed(&mut ws);
    assert!(connect(&app, &app.origin(), true).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn shared_snapshots_track_machine_changes_and_never_accept_commands() {
    let app = start().await;
    let mut a = connect(&app, &app.origin(), true).unwrap();
    let mut b = connect(&app, &app.origin(), true).unwrap();
    assert_eq!(snapshot(&mut a)["machines"], json!([]));
    assert_eq!(snapshot(&mut b)["machines"], json!([]));
    let (status, created) = app.json(Method::POST, "/api/machines", Some(json!({
        "name": "local-fixture", "host": "127.0.0.1", "ssh_port": 1, "ssh_user": "coder", "power_method": "none"
    }))).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].clone();
    for ws in [&mut a, &mut b] {
        let frame = (0..5)
            .map(|_| snapshot(ws))
            .find(|f| f["machines"][0]["id"] == id)
            .expect("machine snapshot");
        assert_eq!(frame["machines"][0]["id"], id);
        // Runner state is part of the same view as the REST response.
        assert_eq!(frame["machines"][0]["ci_runner"]["state"], "disabled");
        // Not a ready SSH host: unknown, not an asserted empty session list.
        assert_eq!(frame["sessions"][0]["sessions"], Value::Null);
    }
    block_in_place(|| {
        a.send(Message::Text(
            r#"{"type":"command","method":"DELETE","path":"/api/machines/1"}"#.into(),
        ))
        .unwrap()
    });
    assert_closed(&mut a);
    let (status, machines) = app.json(Method::GET, "/api/machines", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(machines.as_array().unwrap().len(), 1);
}

fn assert_closed(ws: &mut WebSocket<TcpStream>) {
    // At most an already-buffered snapshot may precede the close.
    for _ in 0..3 {
        match block_in_place(|| ws.read()) {
            Ok(Message::Close(_))
            | Err(
                tungstenite::Error::ConnectionClosed
                | tungstenite::Error::AlreadyClosed
                | tungstenite::Error::Protocol(_),
            ) => return,
            Err(tungstenite::Error::Io(error))
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::UnexpectedEof
                        | std::io::ErrorKind::BrokenPipe
                ) =>
            {
                return;
            }
            Err(error) => panic!("socket did not close: {error}"),
            Ok(_) => {}
        }
    }
    panic!("socket kept sending after revocation or forbidden input");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sessions_are_observed_by_the_shared_producer() {
    if !common::have_tmux() {
        return;
    }
    let app = start().await;
    let sshd = common::sshd::TestSshd::start("events-sessions").await;
    let id = common::enroll::ready_machine(&app, &sshd).await;
    let (status, _) = app
        .json(Method::POST, &format!("/api/machines/{id}/check"), None)
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = app
        .json(
            Method::POST,
            &format!("/api/machines/{id}/sessions"),
            Some(json!({"name":"work"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let mut a = connect(&app, &app.origin(), true).unwrap();
    let mut b = connect(&app, &app.origin(), true).unwrap();
    for ws in [&mut a, &mut b] {
        let frame = (0..12)
            .map(|_| snapshot(ws))
            .find(|f| f["sessions"][0]["sessions"][0]["name"] == "work")
            .expect("real tmux session snapshot");
        assert_eq!(frame["sessions"][0]["machine_id"], id);
        assert!(frame["sessions"][0]["observed_at"].as_i64().unwrap() > 0);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn tunnel_events_stop_when_device_authentication_becomes_required() {
    use lan_c0d3r::auth::TunnelAccess;
    use lan_c0d3r::power::WolSender;
    use lan_c0d3r::probe::StatusBoard;
    use lan_c0d3r::web::{self, AccessPolicy, AppState, Assets};

    let app = start().await;
    app.auth
        .set_tunnel_access(TunnelAccess::Off, "https://gateway.example")
        .await
        .unwrap();
    let (wol, _) = WolSender::recording();
    let state = AppState::new(
        app.db.clone(),
        StatusBoard::default(),
        wol,
        app.auth.clone(),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = web::router(
        Assets::new(common::TABLE),
        state,
        AccessPolicy::tunnel("gateway.example"),
    );
    tokio::spawn(web::serve(listener, router, std::future::pending()));
    let stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(12)))
        .unwrap();
    let mut request = format!("ws://{address}/api/events")
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert(header::HOST, HeaderValue::from_static("gateway.example"));
    request.headers_mut().insert(
        header::ORIGIN,
        HeaderValue::from_static("https://gateway.example"),
    );
    let mut ws = block_in_place(|| tungstenite::client(request, stream).unwrap().0);
    assert_eq!(snapshot(&mut ws)["type"], "snapshot");

    // An unauthenticated device is no longer allowed to read when the gateway
    // switches the tunnel's local authentication back on.
    app.auth
        .set_tunnel_access(TunnelAccess::Totp, "https://gateway.example")
        .await
        .unwrap();
    assert_closed(&mut ws);
}
