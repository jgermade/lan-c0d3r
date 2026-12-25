//! Passkey sign-in over the tunnel, through a fake intergate: registering,
//! signing in, the session as a device, and what ends it (STACK.md, security
//! invariants 3 to 5).

#[path = "common/authenticator.rs"]
mod authenticator;
mod common;

use std::time::Duration;

use authenticator::{Authenticator, VERIFIED, b64};
use common::gate::{self, FakeGate, PUBLIC_HOST, PUBLIC_URL, SUBDOMAIN, eventually};
use common::{TestApp, read_json};
use lan_c0d3r::auth::{Auth, Clock};
use lan_c0d3r::tunnel::passkeys::COOKIE;
use rcgen::{KeyPair, PKCS_ECDSA_P256_SHA256, PublicKeyData, SigningKey};
use reqwest::{Client, Method, StatusCode, header};
use serde_json::{Value, json};
use tokio::task::block_in_place;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{self, http::HeaderValue};

const CEREMONY: &str = "__Host-lan-c0d3r-passkey";

/// A browser on the Internet, with the cookies it was given.
struct Browser {
    client: Client,
    cookies: Vec<(String, String)>,
}

impl Browser {
    fn new(gate: &FakeGate) -> Self {
        Browser {
            client: gate.visitor(None),
            cookies: Vec::new(),
        }
    }

    fn with(gate: &FakeGate, name: &str, value: &str) -> Self {
        let mut browser = Browser::new(gate);
        browser.cookies.push((name.into(), value.into()));
        browser
    }

    fn cookie(&self, name: &str) -> Option<&str> {
        self.cookies
            .iter()
            .find(|(known, _)| known == name)
            .map(|(_, value)| value.as_str())
    }

    fn header(&self) -> String {
        let pairs: Vec<_> = self
            .cookies
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect();
        pairs.join("; ")
    }

    /// The answer, and the raw `Set-Cookie`s, which it follows.
    async fn send(
        &mut self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value, Vec<String>) {
        let mut request = self
            .client
            .request(method, format!("{PUBLIC_URL}{path}"))
            .header(header::ORIGIN, PUBLIC_URL)
            .header(header::COOKIE, self.header());
        if let Some(body) = body {
            request = request
                .header(header::CONTENT_TYPE, "application/json")
                .body(body.to_string());
        }
        let response = request.send().await.unwrap();
        let set: Vec<String> = response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|value| value.to_str().unwrap().to_string())
            .collect();
        for cookie in &set {
            let (name, value) = cookie.split(';').next().unwrap().split_once('=').unwrap();
            self.cookies.retain(|(known, _)| known != name);
            if !value.is_empty() {
                self.cookies.push((name.into(), value.into()));
            }
        }
        let status = response.status();
        let text = response.text().await.unwrap();
        (
            status,
            serde_json::from_str(&text).unwrap_or(Value::Null),
            set,
        )
    }

    async fn get(&mut self, path: &str) -> (StatusCode, Value) {
        let (status, body, _) = self.send(Method::GET, path, None).await;
        (status, body)
    }

    async fn post(&mut self, path: &str, body: Value) -> (StatusCode, Value) {
        let (status, body, _) = self.send(Method::POST, path, Some(body)).await;
        (status, body)
    }

    async fn sign_in(&mut self, key: &mut Authenticator) -> (StatusCode, Value) {
        let (status, options) = self.post("/api/auth/passkey/options", json!({})).await;
        assert_eq!(status, StatusCode::OK, "{options}");
        let credential = key.get(&options, PUBLIC_URL, VERIFIED);
        self.post(
            "/api/auth/passkey/sign-in",
            json!({ "device": "phone", "credential": credential }),
        )
        .await
    }
}

/// The tunnel up and public, and the browser that set lan-c0d3r up.
async fn ready() -> (FakeGate, TestApp, Browser) {
    let gate = FakeGate::start().await;
    let app = common::start_with(Some(gate.https())).await;
    let (_, view) = app.json(Method::GET, "/api/tunnel", None).await;
    let key = view["key"]["public"].as_str().unwrap().to_string();
    gate.authorize(&key);
    let (status, body) = app
        .json(
            Method::PUT,
            "/api/tunnel",
            Some(json!({
                "kind": "intergate",
                "dashboard": gate::DOMAIN,
                "subdomain": SUBDOMAIN,
                "code": app.fresh_code(),
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    gate.wait_forward(SUBDOMAIN, &key).await;
    gate.set_public(true);
    let owner = Browser::with(
        &gate,
        lan_c0d3r::auth::COOKIE,
        app.cookie.as_deref().unwrap(),
    );
    (gate, app, owner)
}

async fn register(app: &TestApp, owner: &mut Browser, name: &str) -> (Authenticator, i64) {
    let mut key = Authenticator::new();
    let (status, options) = owner
        .post(
            "/api/tunnel/passkeys/register",
            json!({ "code": app.fresh_code() }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{options}");
    let credential = key.create(&options, PUBLIC_URL);
    let (status, made) = owner
        .post(
            "/api/tunnel/passkeys/register/finish",
            json!({ "name": name, "credential": credential }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    assert_eq!(made["name"], name);
    assert_eq!(made["last_used_at"], Value::Null);
    (key, made["id"].as_i64().unwrap())
}

#[tokio::test]
async fn a_passkey_signs_a_browser_in_as_a_device() {
    let (gate, app, mut owner) = ready().await;
    let mut phone = Browser::new(&gate);

    // Nothing to sign in with yet.
    assert_eq!(phone.get("/api/auth").await.1["passkey"], false);
    let (status, _) = phone.post("/api/auth/passkey/options", json!({})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (mut key, id) = register(&app, &mut owner, "my phone").await;
    let (_, state) = phone.get("/api/auth").await;
    assert_eq!(
        (&state["passkey"], &state["state"]),
        (&json!(true), &json!("sign_in"))
    );

    let (status, signed_in) = phone.sign_in(&mut key).await;
    assert_eq!(status, StatusCode::OK, "{signed_in}");
    assert_eq!(signed_in["device"]["passkey"], true);
    assert_eq!(signed_in["device"]["via"], "tunnel");
    assert!(phone.cookie(COOKIE).is_some() && phone.cookie(CEREMONY).is_none());
    let (status, _) = phone.get("/api/machines").await;
    assert_eq!(status, StatusCode::OK);
    let (_, devices) = phone.get("/api/devices").await;
    assert_eq!(devices["current"], signed_in["device"]["id"]);
    assert_eq!(devices["devices"].as_array().unwrap().len(), 2);
    let (_, passkeys) = phone.get("/api/tunnel/passkeys").await;
    assert_eq!(passkeys["passkeys"][0]["id"], id);
    assert!(passkeys["passkeys"][0]["last_used_at"].is_i64());
    assert_eq!(passkeys["origin"], PUBLIC_URL);

    // Its cookie means nothing on the LAN.
    let lan = common::anonymous_client()
        .get(app.url("/api/machines"))
        .header(header::COOKIE, phone.header());
    assert_eq!(read_json(lan).await.0, StatusCode::UNAUTHORIZED);

    // Signing in again replaces the device; signing out ends the session.
    let old = phone.header();
    assert_eq!(phone.sign_in(&mut key).await.0, StatusCode::OK);
    let (_, devices) = phone.get("/api/devices").await;
    assert_eq!(devices["devices"].as_array().unwrap().len(), 2);
    let mut stolen = Browser::new(&gate);
    let (name, value) = old.split_once('=').unwrap();
    stolen.cookies.push((name.into(), value.into()));
    assert_eq!(
        stolen.get("/api/machines").await.0,
        StatusCode::UNAUTHORIZED
    );
    let kept = phone.cookie(COOKIE).unwrap().to_string();
    let (status, _) = phone.post("/api/auth/sign-out", json!({})).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(phone.cookie(COOKIE).is_none());
    let mut stolen = Browser::with(&gate, COOKIE, &kept);
    assert_eq!(
        stolen.get("/api/machines").await.0,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn cookies_are_strict_and_a_session_lasts_while_it_is_used() {
    let (gate, app, mut owner) = ready().await;
    let (mut key, _) = register(&app, &mut owner, "phone").await;
    let mut phone = Browser::new(&gate);
    let (_, options, set) = phone
        .send(Method::POST, "/api/auth/passkey/options", Some(json!({})))
        .await;
    let credential = key.get(&options, PUBLIC_URL, VERIFIED);
    let (status, _, mut all) = phone
        .send(
            Method::POST,
            "/api/auth/passkey/sign-in",
            Some(json!({ "device": "phone", "credential": credential })),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    all.extend(set);
    for cookie in &all {
        for part in ["__Host-", "Path=/", "Secure", "HttpOnly", "SameSite=Strict"] {
            assert!(cookie.contains(part), "{part}: {cookie}");
        }
    }

    // In use, it slides; a request with no answer of its own renews it.
    app.auth.clock().advance(6 * 60);
    let (_, _, set) = phone.send(Method::GET, "/api/health", None).await;
    assert!(
        set.iter()
            .any(|cookie| cookie.starts_with(COOKIE) && cookie.contains("SameSite=Strict")),
        "{set:?}"
    );
    app.auth.clock().advance(6 * 60);
    assert_eq!(phone.get("/api/machines").await.0, StatusCode::OK);

    // Unused, a browser without device-bound sessions is out in ten minutes.
    app.auth.clock().advance(11 * 60);
    assert_eq!(phone.get("/api/machines").await.0, StatusCode::UNAUTHORIZED);
    let devices = app.auth.devices().await.unwrap();
    assert!(devices.iter().all(|device| !device.passkey), "{devices:?}");
}

#[tokio::test]
async fn refused_sign_ins() {
    let (gate, app, mut owner) = ready().await;
    let (mut key, _) = register(&app, &mut owner, "phone").await;
    let mut phone = Browser::new(&gate);
    let begin = |body: &Value, key: &mut Authenticator, origin: &str, flags| json!({ "device": "x", "credential": key.get(body, origin, flags) });

    // Another origin's page, no verification of the user, an unknown key.
    let mut stranger = Authenticator::new();
    let (_, options) = phone.post("/api/auth/passkey/options", json!({})).await;
    stranger.impersonate(&key);
    for (who, origin, flags) in [
        (&mut key, "https://evil.gate.test", VERIFIED),
        (&mut stranger, PUBLIC_URL, VERIFIED),
    ] {
        let body = begin(&options, who, origin, flags);
        let (status, refused) = phone.post("/api/auth/passkey/sign-in", body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(refused["code"], "passkey");
    }
    let (_, options) = phone.post("/api/auth/passkey/options", json!({})).await;
    let body = begin(&options, &mut key, PUBLIC_URL, 0x01);
    let (status, _) = phone.post("/api/auth/passkey/sign-in", body).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Another browser cannot finish it, and the same answer works once.
    let (_, options) = phone.post("/api/auth/passkey/options", json!({})).await;
    let body = begin(&options, &mut key, PUBLIC_URL, VERIFIED);
    let mut other = Browser::new(&gate);
    let (status, _) = other.post("/api/auth/passkey/sign-in", body.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let mut again = Browser::with(&gate, CEREMONY, phone.cookie(CEREMONY).unwrap());
    let (status, _) = phone.post("/api/auth/passkey/sign-in", body.clone()).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = again.post("/api/auth/passkey/sign-in", body).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // None of it counts against the codes: strangers cannot lock those.
    assert_eq!(app.auth.locked_until().await, None);
}

#[tokio::test]
async fn registering_needs_the_tunnel_a_device_and_a_fresh_code() {
    let (gate, app, mut owner) = ready().await;
    let path = "/api/tunnel/passkeys/register";
    let mut stranger = Browser::new(&gate);
    let (status, _) = stranger
        .post(path, json!({ "code": app.fresh_code() }))
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let used = app.fresh_code();
    app.auth.verify_code(&used).await.unwrap();
    let (status, refused) = owner.post(path, json!({ "code": used })).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    let (status, refused) = app
        .json(
            Method::POST,
            path,
            Some(json!({ "code": app.fresh_code() })),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(refused["code"], "not_through_tunnel");

    // Only the device that started it finishes it.
    let (_, options) = owner.post(path, json!({ "code": app.fresh_code() })).await;
    let mut key = Authenticator::new();
    let body = json!({ "name": "phone", "credential": key.create(&options, PUBLIC_URL) });
    let code = app.fresh_code();
    let other = app
        .auth
        .sign_in(&code, "other", lan_c0d3r::auth::Via::Tunnel)
        .await
        .unwrap();
    let mut other = Browser::with(&gate, lan_c0d3r::auth::COOKIE, &other.cookie);
    let finish = format!("{path}/finish");
    assert_eq!(
        other.post(&finish, body.clone()).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        owner.post(&finish, body.clone()).await.0,
        StatusCode::CREATED
    );
    assert_eq!(owner.post(&finish, body).await.0, StatusCode::FORBIDDEN);
    // Registering leaves no session behind.
    assert!(app.auth.devices().await.unwrap().iter().all(|d| !d.passkey));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_ends_a_passkey_session() {
    let (gate, app, mut owner) = ready().await;
    let (mut lost, lost_id) = register(&app, &mut owner, "lost phone").await;
    let (mut kept, _) = register(&app, &mut owner, "laptop").await;
    let mut phone = Browser::new(&gate);
    let mut laptop = Browser::new(&gate);
    assert_eq!(phone.sign_in(&mut lost).await.0, StatusCode::OK);
    assert_eq!(laptop.sign_in(&mut kept).await.0, StatusCode::OK);

    // An open WebSocket closes when its passkey is removed, from the LAN.
    let socket = events(&gate, &phone).await;
    let remove = format!("/api/tunnel/passkeys/{lost_id}/remove");
    let (status, _) = app
        .json(Method::POST, &remove, Some(json!({ "code": "000000" })))
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(phone.get("/api/machines").await.0, StatusCode::OK);
    let (status, _) = app
        .json(
            Method::POST,
            &remove,
            Some(json!({ "code": app.fresh_code() })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    wait_closed(socket);
    assert_eq!(phone.get("/api/machines").await.0, StatusCode::UNAUTHORIZED);
    let (_, options) = phone.post("/api/auth/passkey/options", json!({})).await;
    let body = json!({ "device": "x", "credential": lost.get(&options, PUBLIC_URL, VERIFIED) });
    let (status, _) = phone.post("/api/auth/passkey/sign-in", body).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(laptop.get("/api/machines").await.0, StatusCode::OK);

    // Revoking the device ends the other one.
    let devices = app.auth.devices().await.unwrap();
    let device = devices.iter().find(|device| device.passkey).unwrap().id;
    assert!(app.auth.revoke(device).await.unwrap());
    assert_eq!(
        laptop.get("/api/machines").await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(laptop.sign_in(&mut kept).await.0, StatusCode::OK);

    // `totp reset`, run as another process does, removes the passkeys too.
    let elsewhere = Auth::new(app.db.clone(), Clock::default(), "cli");
    elsewhere.reset().await.unwrap();
    eventually("signed out", || async {
        app.auth.devices().await.unwrap().is_empty()
    })
    .await;
    let (status, body) = laptop.get("/api/machines").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], "setup_required");
    let (status, _) = laptop.post("/api/auth/passkey/options", json!({})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

async fn set_access(app: &TestApp, mode: &str) -> (StatusCode, Value) {
    let body = json!({ "mode": mode, "code": app.fresh_code() });
    app.json(Method::POST, "/api/tunnel/access", Some(body))
        .await
}

/// The event stream of a signed-in browser, open.
async fn events(gate: &FakeGate, browser: &Browser) -> tungstenite::WebSocket<std::net::TcpStream> {
    let front = gate.plain_front().await;
    let cookie = browser.header();
    block_in_place(|| {
        let stream = std::net::TcpStream::connect(front).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut request = format!("ws://{PUBLIC_HOST}/api/events")
            .into_client_request()
            .unwrap();
        let headers = request.headers_mut();
        headers.insert(header::ORIGIN, HeaderValue::from_static(PUBLIC_URL));
        headers.insert(header::COOKIE, HeaderValue::from_str(&cookie).unwrap());
        tungstenite::client(request, stream).expect("the upgrade").0
    })
}

fn wait_closed(mut socket: tungstenite::WebSocket<std::net::TcpStream>) {
    block_in_place(|| {
        loop {
            match socket.read() {
                Ok(message) if message.is_close() => break,
                Ok(_) => {}
                Err(tungstenite::Error::Io(error)) => {
                    assert!(error.kind() != std::io::ErrorKind::WouldBlock, "still open");
                    break;
                }
                Err(_) => break,
            }
        }
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_passkeys_sign_in_once_that_is_on() {
    let (gate, app, mut owner) = ready().await;
    let code = app.fresh_code();
    let old = app
        .auth
        .sign_in(&code, "old", lan_c0d3r::auth::Via::Tunnel)
        .await
        .unwrap();
    let mut old = Browser::with(&gate, lan_c0d3r::auth::COOKIE, &old.cookie);

    // Not before a passkey has worked, or everyone could be left out.
    assert_eq!(set_access(&app, "passkey").await.0, StatusCode::CONFLICT);
    let (mut key, id) = register(&app, &mut owner, "phone").await;
    assert_eq!(set_access(&app, "passkey").await.0, StatusCode::CONFLICT);
    let mut phone = Browser::new(&gate);
    assert_eq!(phone.sign_in(&mut key).await.0, StatusCode::OK);
    let (status, _) = app
        .json(
            Method::POST,
            "/api/tunnel/access",
            Some(json!({ "mode": "passkey", "code": "000000" })),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let socket = events(&gate, &old).await;
    // The LAN's cookie, used over the tunnel.
    let copied = events(&gate, &owner).await;
    let (status, view) = set_access(&app, "passkey").await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(view["access"], "passkey");

    // Whoever signed in with a code through the tunnel is out, sockets
    // included; the passkey and the LAN are not.
    wait_closed(socket);
    wait_closed(copied);
    assert_eq!(old.get("/api/machines").await.0, StatusCode::UNAUTHORIZED);
    // Even a cookie of the LAN's, which still names a device.
    assert_eq!(owner.get("/api/machines").await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(phone.get("/api/machines").await.0, StatusCode::OK);
    let (status, _) = app.json(Method::GET, "/api/machines", None).await;
    assert_eq!(status, StatusCode::OK);

    // Codes are not even looked at: strangers lock nobody out.
    let mut stranger = Browser::new(&gate);
    for code in ["000000", "111111", "222222", "333333", "444444", "555555"] {
        let (status, refused) = stranger
            .post("/api/auth/sign-in", json!({ "code": code, "device": "x" }))
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(refused["code"], "passkey_only");
    }
    assert_eq!(app.auth.locked_until().await, None);
    let (_, state) = stranger.get("/api/auth").await;
    assert_eq!(state["state"], "sign_in");
    assert_eq!(
        (&state["code"], &state["passkey"]),
        (&json!(false), &json!(true))
    );
    // Nor are they told the version.
    assert_eq!(
        stranger.get("/api/health").await.1,
        json!({ "status": "ok" })
    );
    assert!(phone.get("/api/health").await.1["version"].is_string());

    // The self-check asks for something behind the sign-in, and is refused.
    let (status, check) = app.json(Method::POST, "/api/tunnel/check", None).await;
    assert_eq!(status, StatusCode::OK, "{check}");
    assert_eq!(
        (&check["result"], &check["status"]),
        (&json!("not_reached"), &json!(401))
    );

    // The only passkey that has worked stays, whatever others there are.
    let (_, unused) = register(&app, &mut phone, "unused").await;
    let remove = |id: i64| format!("/api/tunnel/passkeys/{id}/remove");
    let body = |app: &TestApp| Some(json!({ "code": app.fresh_code() }));
    let (status, _) = app.json(Method::POST, &remove(id), body(&app)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = app.json(Method::POST, &remove(unused), body(&app)).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Back to codes, from the LAN.
    assert_eq!(set_access(&app, "totp").await.0, StatusCode::OK);
    assert_eq!(stranger.get("/api/auth").await.1["code"], true);
    let (status, _) = app.json(Method::POST, &remove(id), body(&app)).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn at_another_address_codes_sign_in_again() {
    let (gate, app, mut owner) = ready().await;
    let (mut key, _) = register(&app, &mut owner, "phone").await;
    let mut phone = Browser::new(&gate);
    assert_eq!(phone.sign_in(&mut key).await.0, StatusCode::OK);
    assert_eq!(set_access(&app, "passkey").await.0, StatusCode::OK);

    let mut settings = app.db.tunnel_settings().await.unwrap().unwrap();
    settings.subdomain = "elsewhere".into();
    app.db.save_tunnel_settings(settings).await.unwrap();
    let (_, view) = app.json(Method::GET, "/api/tunnel", None).await;
    assert_eq!(view["access"], "totp");
    assert_eq!(view["passkey_lapsed"], true);
    assert_eq!(view["passkey_ready"], false);
    assert_eq!(set_access(&app, "passkey").await.0, StatusCode::CONFLICT);
    // Choosing codes settles it.
    assert_eq!(set_access(&app, "totp").await.1["passkey_lapsed"], false);
}

/// The key a browser with device-bound sessions keeps in its hardware.
struct Bound(KeyPair);

impl Bound {
    fn new() -> Self {
        Bound(KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap())
    }

    /// The signed answer to `challenge`, with the public key to bind it.
    fn proof(&self, challenge: &str, binding: bool) -> String {
        let mut head = json!({ "typ": "dbsc+jwt", "alg": "ES256" });
        if binding {
            let point = self.0.der_bytes();
            head["jwk"] = json!({ "kty": "EC", "crv": "P-256",
                                  "x": b64(&point[1..33]), "y": b64(&point[33..]) });
        }
        let signed = format!(
            "{}.{}",
            b64(head.to_string().as_bytes()),
            b64(json!({ "jti": challenge }).to_string().as_bytes())
        );
        // DER's two integers, as JOSE has them: 32 bytes each.
        let der = self.0.sign(signed.as_bytes()).unwrap();
        let (mut raw, mut rest) = (Vec::new(), &der[2..]);
        for _ in 0..2 {
            let (integer, after) = rest[2..].split_at(rest[1].into());
            let digits = &integer[integer.len().saturating_sub(32)..];
            raw.resize(raw.len() + 32 - digits.len(), 0);
            raw.extend(digits);
            rest = after;
        }
        format!("{signed}.{}", b64(&raw))
    }
}

/// One of the browser's own requests: the status, the headers and the body.
async fn dbsc(
    browser: &mut Browser,
    path: &str,
    origin: Option<&str>,
    headers: &[(&str, &str)],
) -> (StatusCode, header::HeaderMap, Value) {
    let mut request = browser
        .client
        .post(format!("{PUBLIC_URL}/api/auth/dbsc/{path}"))
        .header(header::COOKIE, browser.header());
    if let Some(origin) = origin {
        request = request.header(header::ORIGIN, origin);
    }
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let response = request.send().await.unwrap();
    let (status, headers) = (response.status(), response.headers().clone());
    if let Some(set) = headers.get(header::SET_COOKIE) {
        let value = set.to_str().unwrap().split([';', '=']).nth(1).unwrap();
        browser.cookies.retain(|(name, _)| name != COOKIE);
        browser.cookies.push((COOKIE.into(), value.into()));
    }
    let body = serde_json::from_str(&response.text().await.unwrap()).unwrap_or(Value::Null);
    (status, headers, body)
}

/// What `name="..."` says in a header, or its first quoted value.
fn quoted(header: &header::HeaderValue, name: &str) -> String {
    let text = header.to_str().unwrap();
    let from = text.find(name).unwrap() + name.len();
    text[from..].split('"').nth(1).unwrap().to_string()
}

/// Signs in with `key` and binds the session: the browser, its key and the
/// session's name for the browser.
async fn bound(gate: &FakeGate, key: &mut Authenticator) -> (Browser, Bound, String) {
    let mut phone = Browser::new(gate);
    let (_, options) = phone.post("/api/auth/passkey/options", json!({})).await;
    let credential = key.get(&options, PUBLIC_URL, VERIFIED);
    let response = phone
        .client
        .post(format!("{PUBLIC_URL}/api/auth/passkey/sign-in"))
        .header(header::ORIGIN, PUBLIC_URL)
        .header(header::COOKIE, phone.header())
        .header(header::CONTENT_TYPE, "application/json")
        .body(json!({ "device": "phone", "credential": credential }).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let offer = &response.headers()["secure-session-registration"];
    assert!(offer.to_str().unwrap().contains("/api/auth/dbsc/register"));
    let challenge = quoted(offer, "challenge");
    let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
    let token = cookie.split([';', '=']).nth(1).unwrap().to_string();
    phone.cookies = vec![(COOKIE.into(), token)];

    let device = Bound::new();
    let proof = device.proof(&challenge, true);
    let (status, headers, told) = dbsc(
        &mut phone,
        "register",
        Some(PUBLIC_URL),
        &[("secure-session-response", &proof)],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{told}");
    assert_eq!(told["refresh_url"], "/api/auth/dbsc/refresh");
    // The browser compares it with the cookie it was given.
    let credential = &told["credentials"][0];
    assert_eq!(credential["name"], COOKIE);
    let cookie = headers[header::SET_COOKIE].to_str().unwrap();
    for attribute in credential["attributes"].as_str().unwrap().split("; ") {
        assert!(cookie.contains(attribute), "{attribute} in {cookie}");
    }
    let id = told["session_identifier"].as_str().unwrap().to_string();
    (phone, device, id)
}

#[tokio::test]
async fn a_bound_session_lasts_a_day_unused() {
    let (gate, app, mut owner) = ready().await;
    let (mut key, _) = register(&app, &mut owner, "phone").await;
    let (mut phone, device, id) = bound(&gate, &mut key).await;
    assert_eq!(phone.get("/api/machines").await.0, StatusCode::OK);
    let (_, devices) = phone.get("/api/devices").await;
    let list = devices["devices"].as_array().unwrap();
    assert!(
        list.iter().any(|device| device["bound"] == true),
        "{list:?}"
    );

    // The cookie is over in ten minutes, and stolen it is worth no more.
    app.auth.clock().advance(23 * 3600);
    assert_eq!(phone.get("/api/machines").await.0, StatusCode::UNAUTHORIZED);
    // The browser renews it: a challenge first, then its proof.
    let named = ("sec-secure-session-id", id.as_str());
    let (status, headers, _) = dbsc(&mut phone, "refresh", Some(PUBLIC_URL), &[named]).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let proof = device.proof(&quoted(&headers["secure-session-challenge"], ""), false);
    // The origin check stays: neither another page nor none at all.
    let answer = [named, ("secure-session-response", proof.as_str())];
    for origin in [None, Some("https://evil.gate.test")] {
        let (status, headers, _) = dbsc(&mut phone, "refresh", origin, &answer).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(!headers.contains_key("secure-session-challenge"));
    }
    let (status, _, told) = dbsc(&mut phone, "refresh", Some(PUBLIC_URL), &answer).await;
    assert_eq!(status, StatusCode::OK, "{told}");
    assert_eq!(phone.get("/api/machines").await.0, StatusCode::OK);

    // A day without use ends it.
    app.auth.clock().advance(25 * 3600);
    let (status, _, told) = dbsc(&mut phone, "refresh", Some(PUBLIC_URL), &[named]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(told["continue"], false);
}

async fn set_session(app: &TestApp, minutes: i64) -> (StatusCode, Value) {
    let body = json!({ "minutes": minutes, "code": app.fresh_code() });
    app.json(Method::POST, "/api/tunnel/passkeys/session", Some(body))
        .await
}

#[tokio::test]
async fn how_long_an_unbound_session_lasts_can_be_chosen() {
    const HOUR: i64 = 3600;
    let (gate, app, mut owner) = ready().await;
    let (mut key, _) = register(&app, &mut owner, "phone").await;
    let clock = app.auth.clock();
    let mut early = Browser::new(&gate);
    assert_eq!(early.sign_in(&mut key).await.0, StatusCode::OK);

    // One of the choices, with a fresh code, by someone signed in.
    let path = "/api/tunnel/passkeys/session";
    assert_eq!(
        set_session(&app, 7 * 24 * 60).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let body = json!({ "minutes": 720, "code": "000000" });
    let (status, _) = app.json(Method::POST, path, Some(body.clone())).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _) = Browser::new(&gate).post(path, body).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (_, view) = early.get("/api/tunnel/passkeys").await;
    assert_eq!(view["unbound_minutes"], 10);
    let (status, view) = set_session(&app, 720).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(view["unbound_minutes"], 720);

    // Both who was in and who comes in later get it, cookie included.
    let mut late = Browser::new(&gate);
    assert_eq!(late.sign_in(&mut key).await.0, StatusCode::OK);
    let (_, _, set) = early.send(Method::GET, "/api/machines", None).await;
    assert!(
        set.iter().any(|cookie| cookie.contains("Max-Age=43200")),
        "{set:?}"
    );
    // It slides with use, though not at every request.
    let (_, _, set) = early.send(Method::GET, "/api/machines", None).await;
    assert!(set.is_empty(), "{set:?}");
    clock.advance(11 * HOUR);
    assert_eq!(early.get("/api/machines").await.0, StatusCode::OK);
    clock.advance(11 * HOUR);
    assert_eq!(early.get("/api/machines").await.0, StatusCode::OK);
    assert_eq!(late.get("/api/machines").await.0, StatusCode::UNAUTHORIZED);

    // Less counts at once for whoever is in.
    assert_eq!(set_session(&app, 60).await.0, StatusCode::OK);
    clock.advance(HOUR + 1);
    assert_eq!(early.get("/api/machines").await.0, StatusCode::UNAUTHORIZED);

    // However much it is used, seven days are the most.
    assert_eq!(set_session(&app, 1440).await.0, StatusCode::OK);
    assert_eq!(early.sign_in(&mut key).await.0, StatusCode::OK);
    for _ in 0..8 {
        clock.advance(20 * HOUR);
        assert_eq!(early.get("/api/machines").await.0, StatusCode::OK);
    }
    clock.advance(9 * HOUR);
    assert_eq!(early.get("/api/machines").await.0, StatusCode::UNAUTHORIZED);

    // A bound one keeps its short cookie, which only its device renews.
    let (mut phone, _, _) = bound(&gate, &mut key).await;
    assert_eq!(phone.get("/api/machines").await.0, StatusCode::OK);
    clock.advance(11 * 60);
    assert_eq!(phone.get("/api/machines").await.0, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_bound_session_ends_with_its_device_or_a_false_proof() {
    let (gate, app, mut owner) = ready().await;
    let (mut key, _) = register(&app, &mut owner, "phone").await;

    // Another device's key.
    let (mut phone, _, id) = bound(&gate, &mut key).await;
    let named = ("sec-secure-session-id", id.as_str());
    let (_, headers, _) = dbsc(&mut phone, "refresh", Some(PUBLIC_URL), &[named]).await;
    let challenge = quoted(&headers["secure-session-challenge"], "");
    let proof = Bound::new().proof(&challenge, false);
    let answer = [named, ("secure-session-response", proof.as_str())];
    let (status, _, _) = dbsc(&mut phone, "refresh", Some(PUBLIC_URL), &answer).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(phone.get("/api/machines").await.0, StatusCode::UNAUTHORIZED);

    // A device revoked from the LAN cannot renew.
    let (mut phone, _, id) = bound(&gate, &mut key).await;
    let devices = app.auth.devices().await.unwrap();
    let revoked = devices.iter().find(|device| device.bound).unwrap();
    app.auth.revoke(revoked.id).await.unwrap();
    let named = ("sec-secure-session-id", id.as_str());
    let (status, _, _) = dbsc(&mut phone, "refresh", Some(PUBLIC_URL), &[named]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Strangers, and the LAN, have nothing to bind or renew.
    let mut stranger = Browser::new(&gate);
    for path in ["register", "refresh"] {
        let (status, _, _) = dbsc(&mut stranger, path, Some(PUBLIC_URL), &[]).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let url = format!("/api/auth/dbsc/{path}");
        let (status, _) = app.json(Method::POST, &url, None).await;
        assert_eq!(status, StatusCode::CONFLICT);
    }
}

#[tokio::test]
async fn a_new_address_signs_out_who_came_through_the_old_one() {
    let (gate, app, mut owner) = ready().await;
    let (mut key, _) = register(&app, &mut owner, "phone").await;
    let mut phone = Browser::new(&gate);
    assert_eq!(phone.sign_in(&mut key).await.0, StatusCode::OK);
    let save = |subdomain: &str| {
        Some(json!({ "kind": "intergate", "dashboard": gate::DOMAIN,
                     "subdomain": subdomain, "code": app.fresh_code() }))
    };
    let vias = || async {
        let devices = app.auth.devices().await.unwrap();
        devices.iter().filter(|device| device.passkey).count()
    };

    // The same address again changes nothing.
    let (status, body) = app.json(Method::PUT, "/api/tunnel", save(SUBDOMAIN)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(vias().await, 1);
    let (status, body) = app
        .json(Method::PUT, "/api/tunnel", save("elsewhere"))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(vias().await, 0);
    // The LAN's stay.
    let (status, _) = app.json(Method::GET, "/api/machines", None).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn strangers_that_never_finish_keep_nobody_out() {
    use lan_c0d3r::tunnel::visitors::MAX_CONNECTIONS;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    let (gate, app, mut owner) = ready().await;
    let (mut key, _) = register(&app, &mut owner, "phone").await;
    let mut phone = Browser::new(&gate);
    assert_eq!(phone.sign_in(&mut key).await.0, StatusCode::OK);
    let socket = events(&gate, &phone).await;

    let front = gate.plain_front().await;
    let mut stuck = Vec::new();
    for _ in 0..MAX_CONNECTIONS + 40 {
        let mut stream = TcpStream::connect(front).await.unwrap();
        let head = format!(
            "POST /api/auth/sign-in HTTP/1.1\r\nHost: {PUBLIC_HOST}\r\nOrigin: {PUBLIC_URL}\r\n\
             Content-Type: application/json\r\nContent-Length: 60000\r\n\r\n{{"
        );
        stream.write_all(head.as_bytes()).await.unwrap();
        stuck.push(stream);
    }
    // The oldest are already answered, or cut.
    let mut answer = Vec::new();
    let read = stuck[0].read_to_end(&mut answer);
    tokio::time::timeout(Duration::from_secs(5), read)
        .await
        .expect("the oldest gives way")
        .ok();

    // Who is in stays in, and who wants to get in does.
    assert_eq!(phone.get("/api/machines").await.0, StatusCode::OK);
    let mut other = Browser::new(&gate);
    assert_eq!(other.sign_in(&mut key).await.0, StatusCode::OK);
    block_in_place(|| {
        let mut socket = socket;
        assert!(socket.read().unwrap().is_text(), "the open socket works");
    });

    // A body too big for a stranger is refused without waiting for it.
    let mut stranger = Browser::new(&gate);
    let (status, _) = stranger
        .post(
            "/api/auth/sign-in",
            json!({ "code": "1".repeat(70_000), "device": "x" }),
        )
        .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
}
