//! A lan-c0d3r server on a free loopback port, with an in-memory database
//! and a Wake-on-LAN sender that records packets instead of sending them.
//!
//! `start` sets TOTP up and signs its client in, as the setup page would, so
//! the tests of other features need not; `start_unenrolled` does not.

#![allow(dead_code)] // each test file uses part of it

pub mod enroll;
pub mod gate;
pub mod sshd;

use std::net::SocketAddr;

use lan_c0d3r::auth::{Auth, COOKIE, Clock, Via};
use lan_c0d3r::db::Db;
use lan_c0d3r::power::{SentPackets, WolSender};
use lan_c0d3r::probe::StatusBoard;
use lan_c0d3r::totp;
use lan_c0d3r::tunnel::{Https, Tunnel};
use lan_c0d3r::web::{self, AccessPolicy, AppState, Assets, assets::Asset};
use reqwest::{Client, Method, RequestBuilder, StatusCode, header};
use serde_json::Value;

pub static TABLE: &[Asset] = &[
    Asset {
        path: "/assets/app-1a2b.js",
        content_type: "text/javascript; charset=utf-8",
        etag: "aaaa",
        identity: b"console.log('identity')",
        br: Some(b"brotli bytes"),
        gzip: Some(b"gzip bytes"),
    },
    Asset {
        path: "/index.html",
        content_type: "text/html; charset=utf-8",
        etag: "1111",
        identity: b"<!doctype html><title>test</title>",
        br: None,
        gzip: None,
    },
];

pub struct TestApp {
    pub address: SocketAddr,
    /// Signed in, if `start` made the app: it sends the device cookie.
    pub client: Client,
    pub sent: SentPackets,
    /// The server's database, for setting up states the API cannot reach.
    pub db: Db,
    /// The server's access control; its clock moves with `fresh_code`.
    pub auth: Auth,
    /// The server's tunnel, started as `serve` starts it.
    pub tunnel: Tunnel,
    /// The TOTP secret, once set up.
    pub secret: Option<Vec<u8>>,
    /// Exact TOTP code accepted during the fixture's initial setup.
    pub setup_code: Option<String>,
    /// The value of the client's device cookie, once signed in.
    pub cookie: Option<String>,
}

/// A client that sends no cookie unless told to.
pub fn anonymous_client() -> Client {
    // No proxy: the environment may set one, and this is loopback.
    Client::builder().no_proxy().build().unwrap()
}

/// A server with TOTP set up, and a client signed in to it.
pub async fn start() -> TestApp {
    start_with(None).await
}

/// `start`, with a tunnel that makes its HTTPS requests with `https`
/// (`gate::FakeGate::https`) instead of trusting the system's roots.
pub async fn start_with(https: Option<Https>) -> TestApp {
    sign_in(start_unenrolled_with(https).await).await
}

/// `start`, with the database in `data_dir`, where the binary can open it
/// too (tests/cli.rs).
pub async fn start_in(data_dir: &std::path::Path) -> TestApp {
    sign_in(serve(Db::open(data_dir).unwrap(), None, None).await).await
}

/// Sets TOTP up, as the setup page would, and signs the client in.
async fn sign_in(mut app: TestApp) -> TestApp {
    let auth = &app.auth;
    let token = auth.new_setup_token().await.unwrap();
    let session = auth.claim_setup(&token).await.unwrap();
    let secret = auth.setup_enrollment(&session).await.unwrap().secret;
    let code = totp::code(&secret, totp::step_at(auth.now()));
    let signed_in = auth
        .confirm_setup(&session, &code, "tests", Via::Lan)
        .await
        .unwrap();
    let mut headers = header::HeaderMap::new();
    headers.insert(
        header::COOKIE,
        format!("{COOKIE}={}", signed_in.cookie).parse().unwrap(),
    );
    app.client = Client::builder()
        .no_proxy()
        .default_headers(headers)
        .build()
        .unwrap();
    app.secret = Some(secret);
    app.setup_code = Some(code);
    app.cookie = Some(signed_in.cookie);
    app
}

/// A server on first run: no secret, no device.
pub async fn start_unenrolled() -> TestApp {
    start_unenrolled_with(None).await
}

pub async fn start_unenrolled_with(https: Option<Https>) -> TestApp {
    serve(Db::open_in_memory().unwrap(), https, None).await
}

pub async fn start_with_host_socket(path: &std::path::Path) -> TestApp {
    sign_in(serve(Db::open_in_memory().unwrap(), None, Some(path)).await).await
}

async fn serve(db: Db, https: Option<Https>, host_socket: Option<&std::path::Path>) -> TestApp {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (wol, sent) = WolSender::recording();
    let auth = Auth::new(db.clone(), Clock::default(), "test-gw");
    let mut state = AppState::new(db.clone(), StatusBoard::default(), wol, auth.clone());
    if let Some(path) = host_socket {
        state.host_terminal_socket = path.into();
    }
    if let Some(https) = https {
        state.tunnel = Tunnel::new(db.clone(), auth.clone(), https);
    }
    let tunnel = state.tunnel.clone();
    tunnel
        .start(web::tunnel_router(Assets::new(TABLE), state.clone()))
        .await
        .unwrap();
    let router = web::router(Assets::new(TABLE), state, AccessPolicy::loopback());
    tokio::spawn(web::serve(listener, router, std::future::pending()));
    TestApp {
        address,
        client: anonymous_client(),
        sent,
        db,
        auth,
        tunnel,
        secret: None,
        setup_code: None,
        cookie: None,
    }
}

impl TestApp {
    /// A code nobody used yet: moves the server's clock to the next step.
    pub fn fresh_code(&self) -> String {
        self.auth.clock().advance(totp::STEP_SECONDS);
        self.code_now()
    }

    /// The code for the server's current step.
    pub fn code_now(&self) -> String {
        let secret = self.secret.as_ref().expect("TOTP is set up");
        totp::code(secret, totp::step_at(self.auth.now()))
    }

    /// The `Cookie` header value the signed-in client sends.
    pub fn cookie_header(&self) -> String {
        format!("{COOKIE}={}", self.cookie.as_ref().expect("signed in"))
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.address)
    }

    /// The page's own origin, which state changes must carry.
    pub fn origin(&self) -> String {
        format!("http://{}", self.address)
    }

    pub fn get(&self, path: &str) -> RequestBuilder {
        self.client.get(self.url(path))
    }

    /// A same-origin request, as the UI makes it.
    pub fn request(&self, method: Method, path: &str) -> RequestBuilder {
        self.client
            .request(method, self.url(path))
            .header(header::ORIGIN, self.origin())
    }

    /// A same-origin request with a JSON body, read back as JSON.
    pub async fn json(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut request = self.request(method, path);
        if let Some(body) = body {
            request = request
                .header(header::CONTENT_TYPE, "application/json")
                .body(body.to_string());
        }
        read_json(request).await
    }
}

pub async fn read_json(request: RequestBuilder) -> (StatusCode, Value) {
    let response = request.send().await.unwrap();
    let status = response.status();
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let text = response.text().await.unwrap();
    let body = if text.is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&text).unwrap_or_else(|_| panic!("not JSON: {text}"))
    };
    (status, body)
}

/// Whether tmux is installed: tests that need it are skipped otherwise.
pub fn have_tmux() -> bool {
    let found = std::process::Command::new("sh")
        .arg("-c")
        .arg("command -v tmux")
        .output()
        .is_ok_and(|output| output.status.success());
    if !found {
        eprintln!("tmux is not installed: skipped");
    }
    found
}
