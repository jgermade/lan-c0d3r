//! End-to-end checks over a real TCP connection: the static server's caching
//! headers survive axum and hyper, HEAD keeps its Content-Length, and the API
//! is never cached.

use std::net::SocketAddr;

use lan_coders::web::{self, Assets, assets::Asset};
use reqwest::{Client, StatusCode, header};

static TABLE: &[Asset] = &[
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

/// Starts the app on a free loopback port.
async fn start() -> (SocketAddr, Client) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = web::router(Assets::new(TABLE));
    tokio::spawn(web::serve(listener, router, std::future::pending()));
    // No proxy: the environment may set one, and this is loopback.
    let client = Client::builder().no_proxy().build().unwrap();
    (address, client)
}

fn url(address: SocketAddr, path: &str) -> String {
    format!("http://{address}{path}")
}

#[tokio::test]
async fn index_then_revalidation() {
    let (address, client) = start().await;

    let response = client.get(url(address, "/")).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let headers = response.headers().clone();
    assert_eq!(headers[header::CACHE_CONTROL], "no-cache");
    assert_eq!(headers[header::CONTENT_TYPE], "text/html; charset=utf-8");
    assert!(
        headers[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap()
            .contains("script-src 'self'")
    );
    let etag = headers[header::ETAG].to_str().unwrap().to_owned();
    assert_eq!(etag, "\"1111\"");
    assert_eq!(
        response.text().await.unwrap(),
        "<!doctype html><title>test</title>"
    );

    let response = client
        .get(url(address, "/"))
        .header(header::IF_NONE_MATCH, &etag)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(response.headers()[header::ETAG], etag.as_str());
    assert_eq!(response.bytes().await.unwrap().len(), 0);
}

#[tokio::test]
async fn page_routes_get_the_index_and_missing_assets_a_404() {
    let (address, client) = start().await;

    let response = client
        .get(url(address, "/machines/mac-mini-1"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::ETAG], "\"1111\"");

    let response = client
        .get(url(address, "/assets/gone-0000.js"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
}

#[tokio::test]
async fn hashed_assets_are_immutable_per_encoding() {
    let (address, client) = start().await;
    let cases = [
        ("br, gzip", Some("br"), "\"aaaa-br\"", "brotli bytes"),
        ("gzip", Some("gzip"), "\"aaaa-gz\"", "gzip bytes"),
        ("identity", None, "\"aaaa\"", "console.log('identity')"),
    ];
    for (accept, encoding, etag, body) in cases {
        let response = client
            .get(url(address, "/assets/app-1a2b.js"))
            .header(header::ACCEPT_ENCODING, accept)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{accept}");
        let headers = response.headers();
        assert_eq!(
            headers[header::CACHE_CONTROL],
            "public, max-age=31536000, immutable"
        );
        assert_eq!(headers[header::VARY], "Accept-Encoding");
        assert_eq!(headers[header::ETAG], etag);
        assert_eq!(
            headers
                .get(header::CONTENT_ENCODING)
                .map(|v| v.to_str().unwrap()),
            encoding
        );
        assert_eq!(
            headers[header::CONTENT_LENGTH],
            body.len().to_string().as_str()
        );
        // reqwest is built without decompression: these are the raw bytes.
        assert_eq!(response.text().await.unwrap(), body);
    }
}

#[tokio::test]
async fn head_keeps_the_length_and_sends_no_body() {
    let (address, client) = start().await;
    let response = client
        .head(url(address, "/assets/app-1a2b.js"))
        .header(header::ACCEPT_ENCODING, "br")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_LENGTH], "12");
    assert_eq!(response.headers()[header::ETAG], "\"aaaa-br\"");
    assert_eq!(response.bytes().await.unwrap().len(), 0);
}

#[tokio::test]
async fn only_get_and_head() {
    let (address, client) = start().await;
    let response = client.post(url(address, "/")).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(response.headers()[header::ALLOW], "GET, HEAD");
}

#[tokio::test]
async fn the_api_is_never_cached() {
    let (address, client) = start().await;

    let response = client
        .get(url(address, "/api/health"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
    let body: serde_json::Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    assert_eq!(body["status"], "ok");
    assert_eq!(body["version"], lan_coders::VERSION);

    let response = client
        .get(url(address, "/api/unknown"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let body: serde_json::Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    assert_eq!(body["error"], "not found");
}
