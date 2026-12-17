//! A lan-coders server on a free loopback port, with an in-memory database
//! and a Wake-on-LAN sender that records packets instead of sending them.

#![allow(dead_code)] // each test file uses part of it

pub mod enroll;
pub mod sshd;

use std::net::SocketAddr;

use lan_coders::db::Db;
use lan_coders::power::{SentPackets, WolSender};
use lan_coders::probe::StatusBoard;
use lan_coders::web::{self, AccessPolicy, AppState, Assets, assets::Asset};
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
    pub client: Client,
    pub sent: SentPackets,
    /// The server's database, for setting up states the API cannot reach.
    pub db: Db,
}

pub async fn start() -> TestApp {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (wol, sent) = WolSender::recording();
    let db = Db::open_in_memory().unwrap();
    let state = AppState::new(db.clone(), StatusBoard::default(), wol);
    let router = web::router(Assets::new(TABLE), state, AccessPolicy::loopback());
    tokio::spawn(web::serve(listener, router, std::future::pending()));
    // No proxy: the environment may set one, and this is loopback.
    let client = Client::builder().no_proxy().build().unwrap();
    TestApp {
        address,
        client,
        sent,
        db,
    }
}

impl TestApp {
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
