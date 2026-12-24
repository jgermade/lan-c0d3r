//! The tunnel, against a fake intergate (`common::gate`): setting it up from
//! the API, the connection's states, what it serves and to whom, the
//! self-check, key rotation and removal (STACK.md, security invariants 1, 2,
//! 4, 6 and 10).

mod common;

use std::time::{Duration, Instant};

use common::enroll::ready_machine;
use common::gate::{self, DASHBOARD, FakeGate, PUBLIC_HOST, PUBLIC_URL, SUBDOMAIN, eventually};
use common::sshd::TestSshd;
use common::{TestApp, anonymous_client, have_tmux, read_json};
use lan_c0d3r::auth::{TunnelAccess, Via};
use lan_c0d3r::totp;
use lan_c0d3r::tunnel::{Kind, Settings};
use reqwest::{Client, Method, StatusCode, header};
use serde_json::{Value, json};
use tokio::task::block_in_place;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::{self, Message};

async fn ready() -> (FakeGate, TestApp) {
    let gate = FakeGate::start().await;
    let app = common::start_with(Some(gate.https())).await;
    (gate, app)
}

async fn view(app: &TestApp) -> Value {
    let (status, body) = app.json(Method::GET, "/api/tunnel", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

/// The public half of the tunnel's key pair in use, as the UI shows it.
async fn public_key(app: &TestApp) -> String {
    view(app).await["key"]["public"]
        .as_str()
        .unwrap()
        .to_string()
}

async fn save(app: &TestApp, subdomain: &str) -> (StatusCode, Value) {
    let code = app.fresh_code();
    app.json(
        Method::PUT,
        "/api/tunnel",
        Some(json!({
            "kind": "intergate",
            "dashboard": gate::DOMAIN,
            "subdomain": subdomain,
            "code": code,
        })),
    )
    .await
}

/// Waits until the tunnel's state is `state`; gives the whole view.
async fn wait_state(app: &TestApp, state: &str) -> Value {
    let mut last = Value::Null;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let now = view(app).await;
        if now["status"]["state"] == state {
            return now;
        }
        if std::time::Instant::now() > deadline {
            panic!("the tunnel never got to {state}: {last}");
        }
        last = now;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Adds the key to the gate, sets the tunnel up and waits for it.
async fn connect(gate: &FakeGate, app: &TestApp) -> Value {
    let key = public_key(app).await;
    gate.authorize(&key);
    let (status, body) = save(app, SUBDOMAIN).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let connected = wait_state(app, "connected").await;
    gate.wait_forward(SUBDOMAIN, &key).await;
    connected
}

async fn post(app: &TestApp, path: &str, body: Option<Value>) -> (StatusCode, Value) {
    app.json(Method::POST, path, body).await
}

/// A request through the gate, as a browser on the Internet makes it.
async fn visit(client: &Client, method: Method, path: &str) -> (StatusCode, Value) {
    let mut request = client.request(method.clone(), format!("{PUBLIC_URL}{path}"));
    if method != Method::GET {
        request = request.header(header::ORIGIN, PUBLIC_URL);
    }
    read_json(request).await
}

/// A code of the right shape that is not the current one.
fn wrong(code: &str) -> String {
    let digit = (code.as_bytes()[0] - b'0' + 1) % 10;
    format!("{digit}{}", &code[1..])
}

async fn check_result(app: &TestApp) -> Value {
    view(app).await["check"].clone()
}

#[tokio::test]
async fn the_dashboard_tells_where_its_server_is() {
    let (gate, app) = ready().await;
    let discover = |dashboard: &str| {
        post(
            &app,
            "/api/tunnel/discover",
            Some(json!({ "dashboard": dashboard })),
        )
    };

    let (status, found) = discover(gate::DOMAIN).await;
    assert_eq!(status, StatusCode::OK, "{found}");
    assert_eq!(found["dashboard"], DASHBOARD);
    assert_eq!(found["server"], gate.ssh.to_string());
    assert_eq!(found["host_key"], gate.fingerprint());
    assert_eq!(found["domain"], gate::DOMAIN);
    let (status, _) = discover(DASHBOARD).await;
    assert_eq!(status, StatusCode::OK);

    // Only HTTPS: the host key must come with a certificate.
    let (status, body) = discover("http://gate.test").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["field"], "dashboard");

    // Nobody there, or a certificate for another name.
    for name in [gate::CLOSED, gate::WRONG_NAME] {
        let (status, body) = discover(name).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY, "{name}: {body}");
        assert_eq!(body["code"], "unreachable");
    }

    // Something that is not an intergate dashboard.
    let mut plain_http = gate.client_json();
    plain_http["dashboard"] = json!("http://gate.test");
    let mut bad_key = gate.client_json();
    bad_key["host_key"] = json!("MD5:00:11");
    let not_intergate = [
        (404, String::new()),
        (302, String::new()),
        (200, "<html>hello</html>".to_string()),
        (200, json!({ "server": "gate.test:22" }).to_string()),
        (200, bad_key.to_string()),
        (200, plain_http.to_string()),
        (
            200,
            format!("{{\"padding\": \"{}\"}}", "x".repeat(70 << 10)),
        ),
    ];
    for (served, body) in not_intergate {
        gate.serve_client_json(served, &body);
        let (status, answer) = discover(gate::DOMAIN).await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{served} {body:.60}: {answer}"
        );
        assert_eq!(answer["code"], "not_intergate");
    }
}

#[tokio::test]
async fn setting_up_takes_a_fresh_code_and_the_dashboards_host_key() {
    let (gate, app) = ready().await;
    let before = view(&app).await;
    assert_eq!(before["settings"], Value::Null);
    assert_eq!(before["status"]["state"], "off");
    assert_eq!(before["access"], "totp");
    assert_eq!(before["via"], "lan");
    assert!(
        before["key"]["public"]
            .as_str()
            .unwrap()
            .starts_with("ssh-ed25519 ")
    );
    assert_eq!(before["next_key"], Value::Null);

    let code = app.fresh_code();
    let body = |subdomain: &str, code: &str| {
        json!({
            "kind": "intergate",
            "dashboard": gate::DOMAIN,
            // Ignored for intergate: the dashboard says which it is.
            "host_key": "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "subdomain": subdomain,
            "code": code,
        })
    };
    let (status, refused) = app
        .json(
            Method::PUT,
            "/api/tunnel",
            Some(body(SUBDOMAIN, &wrong(&code))),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    assert_eq!(refused["code"], "wrong_code");
    // A mistake in the form does not spend the code.
    let (status, refused) = app
        .json(Method::PUT, "/api/tunnel", Some(body("Not a label", &code)))
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    assert_eq!(refused["field"], "subdomain");
    assert_eq!(view(&app).await["settings"], Value::Null);

    let (status, saved) = app
        .json(Method::PUT, "/api/tunnel", Some(body(SUBDOMAIN, &code)))
        .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let settings = &saved["settings"];
    assert_eq!(settings["kind"], "intergate");
    assert_eq!(settings["dashboard"], DASHBOARD);
    assert_eq!(settings["server"], gate.ssh.to_string());
    assert_eq!(settings["host_key"], gate.fingerprint());
    assert_eq!(settings["domain"], gate::DOMAIN);
    assert_eq!(settings["subdomain"], SUBDOMAIN);
    assert_eq!(settings["url"], PUBLIC_URL);

    // The same code twice is refused.
    let (status, refused) = app
        .json(Method::PUT, "/api/tunnel", Some(body(SUBDOMAIN, &code)))
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");

    // An unreachable dashboard changes nothing.
    let (status, refused) = app
        .json(
            Method::PUT,
            "/api/tunnel",
            Some(json!({
                "kind": "intergate",
                "dashboard": gate::CLOSED,
                "subdomain": SUBDOMAIN,
                "code": app.fresh_code(),
            })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{refused}");
    assert_eq!(view(&app).await["settings"]["dashboard"], DASHBOARD);
}

#[tokio::test]
async fn a_sish_server_takes_the_host_key_the_user_checked() {
    let (gate, app) = ready().await;
    let (status, scanned) = post(
        &app,
        "/api/tunnel/scan",
        Some(json!({ "server": gate.ssh.to_string() })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{scanned}");
    assert_eq!(scanned["host_key"], gate.fingerprint());
    assert_eq!(scanned["algorithm"], "ssh-ed25519");

    let key = public_key(&app).await;
    gate.authorize(&key);
    let sish = |host_key: &str, code: String| {
        json!({
            "kind": "sish",
            "server": gate.ssh.to_string(),
            "domain": gate::DOMAIN,
            "host_key": host_key,
            "subdomain": SUBDOMAIN,
            "code": code,
        })
    };
    let (status, refused) = app
        .json(
            Method::PUT,
            "/api/tunnel",
            Some(sish("not a key", app.fresh_code())),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    assert_eq!(refused["field"], "host_key");
    let (status, saved) = app
        .json(
            Method::PUT,
            "/api/tunnel",
            Some(sish(&gate.fingerprint(), app.fresh_code())),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["settings"]["kind"], "sish");
    assert_eq!(saved["settings"]["dashboard"], Value::Null);
    wait_state(&app, "connected").await;
}

#[tokio::test]
async fn the_key_is_refused_until_it_is_added_to_the_subdomain() {
    let (gate, app) = ready().await;
    let (status, body) = save(&app, SUBDOMAIN).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let refused = wait_state(&app, "key_refused").await;
    assert!(refused["status"]["retry_at"].is_i64(), "{refused}");
    assert_eq!(refused["key"]["verified_at"], Value::Null);

    let key = public_key(&app).await;
    gate.authorize(&key);
    let (status, _) = post(&app, "/api/tunnel/retry", None).await;
    assert_eq!(status, StatusCode::OK);
    let connected = wait_state(&app, "connected").await;
    assert_eq!(connected["status"]["retry_at"], Value::Null);
    assert!(connected["key"]["verified_at"].is_i64(), "{connected}");
    gate.wait_forward(SUBDOMAIN, &key).await;
}

#[tokio::test]
async fn a_subdomain_the_server_does_not_grant_is_refused() {
    let (gate, app) = ready().await;
    gate.authorize(&public_key(&app).await);
    let (status, body) = save(&app, "someone-else").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    wait_state(&app, "forward_refused").await;
}

#[tokio::test]
async fn a_dropped_connection_comes_back() {
    let (gate, app) = ready().await;
    connect(&gate, &app).await;
    let logins = gate.logins();
    gate.drop_connections();
    eventually("a new connection", || async { gate.logins() > logins }).await;
    gate.wait_forward(SUBDOMAIN, &public_key(&app).await).await;
    wait_state(&app, "connected").await;
}

#[tokio::test]
async fn another_host_key_stops_the_tunnel_until_it_is_set_up_again() {
    let (gate, app) = ready().await;
    connect(&gate, &app).await;
    gate.change_host_key();
    gate.drop_connections();
    let changed = wait_state(&app, "host_key_changed").await;
    assert_eq!(changed["status"]["offered"], gate.fingerprint());
    assert_eq!(changed["status"]["retry_at"], Value::Null);

    // No retries on its own: the key was not even offered again.
    let logins = gate.logins();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(gate.logins(), logins);
    assert_eq!(view(&app).await["status"]["state"], "host_key_changed");

    // Setting it up again takes the dashboard's new host key.
    let (status, saved) = save(&app, SUBDOMAIN).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["settings"]["host_key"], gate.fingerprint());
    wait_state(&app, "connected").await;
}

#[tokio::test]
async fn requests_through_the_tunnel_need_a_device_while_totp_is_on() {
    let (gate, app) = ready().await;
    connect(&gate, &app).await;
    gate.set_public(true);
    let stranger = gate.visitor(None);
    let device = gate.visitor(app.cookie.as_deref());

    let (status, auth) = visit(&stranger, Method::GET, "/api/auth").await;
    assert_eq!(status, StatusCode::OK, "{auth}");
    assert_eq!(auth["state"], "sign_in");
    let (status, refused) = visit(&stranger, Method::GET, "/api/machines").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{refused}");
    assert_eq!(refused["code"], "signed_out");

    let (status, machines) = visit(&device, Method::GET, "/api/machines").await;
    assert_eq!(status, StatusCode::OK, "{machines}");
    let (status, tunnel) = visit(&device, Method::GET, "/api/tunnel").await;
    assert_eq!(status, StatusCode::OK, "{tunnel}");
    assert_eq!(tunnel["via"], "tunnel");
    let (status, _) = visit(&device, Method::POST, "/api/tunnel/retry").await;
    assert_eq!(status, StatusCode::OK);
    let page = stranger.get(PUBLIC_URL).send().await.unwrap();
    assert_eq!(page.status(), StatusCode::OK);

    // Another site's page cannot change anything.
    for origin in ["https://evil.test", "http://coders.gate.test"] {
        let response = device
            .post(format!("{PUBLIC_URL}/api/tunnel/retry"))
            .header(header::ORIGIN, origin)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{origin}");
    }

    // The tunnel answers to its public name only.
    let cookie = app.cookie_header();
    for host in ["127.0.0.1", "localhost", "gate.test", "other.gate.test"] {
        let response = gate
            .raw(&format!(
                "GET /api/machines HTTP/1.1\r\nHost: {host}\r\nCookie: {cookie}\r\n\
                 Connection: close\r\n\r\n"
            ))
            .await;
        assert!(response.starts_with("HTTP/1.1 403"), "{host}: {response}");
    }
    let response = gate
        .raw(&format!(
            "GET /api/machines HTTP/1.1\r\nHost: {PUBLIC_HOST}\r\nCookie: {cookie}\r\n\
             Connection: close\r\n\r\n"
        ))
        .await;
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");

    // Only the forward it asked for.
    assert!(gate.open(SUBDOMAIN, "someone-else").await.is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn terminals_work_through_the_tunnel() {
    if !have_tmux() {
        return;
    }
    let (gate, app) = ready().await;
    let sshd = TestSshd::start("tunnel").await;
    let id = ready_machine(&app, &sshd).await;
    let (status, created) = post(
        &app,
        &format!("/api/machines/{id}/sessions"),
        Some(json!({ "name": "work" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    connect(&gate, &app).await;
    let front = gate.plain_front().await;
    let url = format!("ws://{PUBLIC_HOST}/api/machines/{id}/sessions/work/attach?cols=100&rows=30");
    let cookie = app.cookie_header();

    block_in_place(|| {
        let stream = std::net::TcpStream::connect(front).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut request = url.into_client_request().unwrap();
        let headers = request.headers_mut();
        headers.insert(header::ORIGIN, HeaderValue::from_static(PUBLIC_URL));
        headers.insert(header::COOKIE, HeaderValue::from_str(&cookie).unwrap());
        let (mut socket, _) = tungstenite::client(request, stream).expect("the upgrade");
        loop {
            if let Message::Text(text) = socket.read().unwrap() {
                let message: Value = serde_json::from_str(text.as_str()).unwrap();
                assert_eq!(message["type"], "ready", "{message}");
                break;
            }
        }
        // The shell works it out, so the echo of the typing does not count.
        socket
            .send(Message::binary(
                b"echo through-the-$((6*7))-tunnel\r".to_vec(),
            ))
            .unwrap();
        let started = Instant::now();
        let mut output = String::new();
        while !output.contains("through-the-42-tunnel") {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "no answer: {output:?}"
            );
            if let Message::Binary(data) = socket.read().unwrap() {
                output.push_str(&String::from_utf8_lossy(&data));
            }
        }
        let _ = socket.close(None);
        let _ = socket.flush();
    });
}

#[tokio::test]
async fn with_totp_off_the_tunnel_is_open_and_the_lan_is_not() {
    let (gate, app) = ready().await;
    connect(&gate, &app).await;
    gate.set_public(true);
    let stranger = gate.visitor(None);

    // Changing it takes a code.
    let (status, _) = post(&app, "/api/tunnel/access", Some(json!({ "mode": "off" }))).await;
    assert!(status.is_client_error(), "{status}");
    let code = app.fresh_code();
    let (status, refused) = post(
        &app,
        "/api/tunnel/access",
        Some(json!({ "mode": "off", "code": wrong(&code) })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    let (status, off) = post(
        &app,
        "/api/tunnel/access",
        Some(json!({ "mode": "off", "code": code })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{off}");
    assert_eq!(off["access"], "off");

    let (status, auth) = visit(&stranger, Method::GET, "/api/auth").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(auth["state"], "open");
    let (status, machines) = visit(&stranger, Method::GET, "/api/machines").await;
    assert_eq!(status, StatusCode::OK, "{machines}");
    // The LAN still needs a device.
    let response = anonymous_client()
        .get(app.url("/api/machines"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    // The self-check ran by itself, and warns.
    eventually("the self-check", || async {
        check_result(&app).await["result"] == "exposed"
    })
    .await;

    let (status, on) = post(
        &app,
        "/api/tunnel/access",
        Some(json!({ "mode": "totp", "code": app.fresh_code() })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{on}");
    assert_eq!(on["access"], "totp");
    let (status, _) = visit(&stranger, Method::GET, "/api/machines").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    eventually("the warning to clear", || async {
        check_result(&app).await["result"] == "not_checked"
    })
    .await;
}

#[tokio::test]
async fn the_self_check_tells_whether_strangers_reach_lan_c0d3r() {
    let (gate, app) = ready().await;
    let (status, refused) = post(&app, "/api/tunnel/check", None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");

    connect(&gate, &app).await;
    assert_eq!(check_result(&app).await["result"], "not_checked");
    let (status, _) = post(
        &app,
        "/api/tunnel/access",
        Some(json!({ "mode": "off", "code": app.fresh_code() })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    // The subdomain is private: the gate itself answers strangers.
    eventually("the self-check", || async {
        check_result(&app).await["result"] == "not_reached"
    })
    .await;
    let check = check_result(&app).await;
    assert_eq!(check["status"], 302);
    assert!(check["at"].is_i64());

    gate.set_public(true);
    let (status, check) = post(&app, "/api/tunnel/check", None).await;
    assert_eq!(status, StatusCode::OK, "{check}");
    assert_eq!(check["result"], "exposed");

    // Only its own request, and only through the tunnel, counts.
    let stranger = gate.visitor(None);
    let response = stranger
        .get(format!("{PUBLIC_URL}/api/tunnel/probe/0123456789abcdef"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = anonymous_client()
        .get(app.url("/api/tunnel/probe/0123456789abcdef"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn before_set_up_the_tunnel_serves_only_the_setup_page() {
    let gate = FakeGate::start().await;
    let app = common::start_unenrolled_with(Some(gate.https())).await;
    // Neither can be done from the API before set-up.
    let key = app.db.ensure_tunnel_key().await.unwrap();
    gate.authorize(&key.public_line());
    app.db
        .save_tunnel_settings(Settings {
            kind: Kind::Intergate,
            dashboard: Some(DASHBOARD.into()),
            server_host: "127.0.0.1".into(),
            server_port: gate.ssh.port(),
            host_key: gate.fingerprint(),
            domain: gate::DOMAIN.into(),
            subdomain: SUBDOMAIN.into(),
            updated_at: 0,
        })
        .await
        .unwrap();
    app.auth
        .set_tunnel_access(TunnelAccess::Off, gate::PUBLIC_URL)
        .await
        .unwrap();
    app.tunnel.apply().await.unwrap();
    gate.wait_forward(SUBDOMAIN, &key.public_line()).await;
    gate.set_public(true);

    let stranger = gate.visitor(None);
    let (status, auth) = visit(&stranger, Method::GET, "/api/auth").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(auth["state"], "setup");
    let (status, refused) = visit(&stranger, Method::GET, "/api/machines").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{refused}");
    assert_eq!(refused["code"], "setup_required");
}

#[tokio::test]
async fn a_new_key_takes_over_only_once_the_server_accepts_it() {
    let (gate, app) = ready().await;
    connect(&gate, &app).await;
    let old = public_key(&app).await;
    let (status, refused) = post(&app, "/api/tunnel/key/next/try", None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["code"], "no_next_key");

    let (status, created) = post(&app, "/api/tunnel/key/next", None).await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let new = created["next_key"]["public"].as_str().unwrap().to_string();
    assert_ne!(new, old);
    assert_eq!(created["key"]["public"], old.as_str());

    // Not added to the subdomain yet: the old key goes on.
    let (status, refused) = post(&app, "/api/tunnel/key/next/try", None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["code"], "key_refused");
    let back = wait_state(&app, "connected").await;
    assert_eq!(back["key"]["public"], old.as_str());
    assert_eq!(back["next_key"]["public"], new.as_str());
    gate.wait_forward(SUBDOMAIN, &old).await;

    gate.authorize(&new);
    let (status, rotated) = post(&app, "/api/tunnel/key/next/try", None).await;
    assert_eq!(status, StatusCode::OK, "{rotated}");
    assert_eq!(rotated["key"]["public"], new.as_str());
    assert_eq!(rotated["next_key"], Value::Null);
    gate.wait_forward(SUBDOMAIN, &new).await;
    wait_state(&app, "connected").await;

    // A new key can also be thrown away.
    let (status, created) = post(&app, "/api/tunnel/key/next", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(created["next_key"]["public"].is_string());
    let (status, discarded) = app.json(Method::DELETE, "/api/tunnel/key/next", None).await;
    assert_eq!(status, StatusCode::OK, "{discarded}");
    assert_eq!(discarded["next_key"], Value::Null);
    assert_eq!(discarded["key"]["public"], new.as_str());
}

#[tokio::test]
async fn removing_the_tunnel_takes_a_code_and_disconnects() {
    let (gate, app) = ready().await;
    connect(&gate, &app).await;
    let key = public_key(&app).await;

    let (status, _) = app.json(Method::DELETE, "/api/tunnel", None).await;
    assert!(status.is_client_error(), "{status}");
    let code = app.fresh_code();
    let (status, refused) = app
        .json(
            Method::DELETE,
            "/api/tunnel",
            Some(json!({ "code": wrong(&code) })),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    wait_state(&app, "connected").await;

    let (status, removed) = app
        .json(Method::DELETE, "/api/tunnel", Some(json!({ "code": code })))
        .await;
    assert_eq!(status, StatusCode::OK, "{removed}");
    assert_eq!(removed["settings"], Value::Null);
    assert_eq!(removed["status"]["state"], "off");
    gate.wait_no_forward(SUBDOMAIN).await;
    // The key pair stays: setting up again needs nothing new on the server.
    assert_eq!(removed["key"]["public"], key.as_str());
}

#[tokio::test]
async fn resetting_totp_turns_it_back_on_for_the_tunnel() {
    let (_gate, app) = ready().await;
    app.auth
        .set_tunnel_access(TunnelAccess::Off, gate::PUBLIC_URL)
        .await
        .unwrap();
    assert!(!app.auth.device_required(Via::Tunnel).await);
    app.auth.reset().await.unwrap();
    assert!(app.auth.device_required(Via::Tunnel).await);
    // Not a code of the old secret: there is none.
    let secret = app.secret.as_ref().unwrap();
    let code = totp::code(secret, totp::step_at(app.auth.now()));
    assert!(app.auth.verify_code(&code).await.is_err());
}
