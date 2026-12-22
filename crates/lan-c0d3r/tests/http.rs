//! End-to-end checks over a real TCP connection: the static server's caching
//! headers survive axum and hyper, HEAD keeps its Content-Length, the API is
//! never cached, and the access policy guards every route.

mod common;

use common::start;
use reqwest::{StatusCode, header};

#[tokio::test]
async fn index_then_revalidation() {
    let app = start().await;
    let client = &app.client;

    let response = client.get(app.url("/")).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let headers = response.headers().clone();
    assert_eq!(headers[header::CACHE_CONTROL], "no-cache");
    assert_eq!(headers[header::CONTENT_TYPE], "text/html; charset=utf-8");
    let policy = headers[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
    let directives: Vec<&str> = policy.split(';').map(str::trim).collect();
    assert!(directives.contains(&"script-src 'self'"), "{policy}");
    for directive in directives {
        if !directive.starts_with("style-src ") {
            assert!(
                !directive.contains("unsafe"),
                "only styles may be inline: {policy}"
            );
        }
    }
    let etag = headers[header::ETAG].to_str().unwrap().to_owned();
    assert_eq!(etag, "\"1111\"");
    assert_eq!(
        response.text().await.unwrap(),
        "<!doctype html><title>test</title>"
    );

    let response = client
        .get(app.url("/"))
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
    let app = start().await;
    let client = &app.client;

    let response = client
        .get(app.url("/machines/mac-mini-1"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::ETAG], "\"1111\"");

    let response = client
        .get(app.url("/assets/gone-0000.js"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
}

#[tokio::test]
async fn hashed_assets_are_immutable_per_encoding() {
    let app = start().await;
    let client = &app.client;
    let cases = [
        ("br, gzip", Some("br"), "\"aaaa-br\"", "brotli bytes"),
        ("gzip", Some("gzip"), "\"aaaa-gz\"", "gzip bytes"),
        ("identity", None, "\"aaaa\"", "console.log('identity')"),
    ];
    for (accept, encoding, etag, body) in cases {
        let response = client
            .get(app.url("/assets/app-1a2b.js"))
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
    let app = start().await;
    let client = &app.client;
    let response = client
        .head(app.url("/assets/app-1a2b.js"))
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
    let app = start().await;
    let response = app
        .request(reqwest::Method::POST, "/")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(response.headers()[header::ALLOW], "GET, HEAD");
}

#[tokio::test]
async fn the_api_is_never_cached() {
    let app = start().await;
    let client = &app.client;

    let response = client.get(app.url("/api/health")).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
    let body: serde_json::Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    assert_eq!(body["status"], "ok");
    assert_eq!(body["version"], lan_c0d3r::VERSION);

    let response = client.get(app.url("/api/unknown")).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let body: serde_json::Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    assert_eq!(body["error"], "not found");
}

#[tokio::test]
async fn foreign_host_names_get_nothing() {
    let app = start().await;
    // A DNS-rebinding page: an attacker's name resolving to the server.
    for path in ["/", "/assets/app-1a2b.js", "/api/health"] {
        let response = app
            .get(path)
            .header(header::HOST, "rebind.evil.example")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path}");
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    }
    let response = app
        .get("/api/health")
        .header(header::HOST, format!("localhost:{}", app.address.port()))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK, "localhost is fine");
}

#[tokio::test]
async fn state_changes_from_other_origins_are_refused() {
    let app = start().await;
    let body = r#"{"name":"x","host":"10.0.0.1","ssh_user":"coder"}"#;
    for origin in [None, Some("http://evil.example"), Some("null")] {
        let mut request = app
            .client
            .post(app.url("/api/machines"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(body);
        if let Some(origin) = origin {
            request = request.header(header::ORIGIN, origin);
        }
        let (status, error) = common::read_json(request).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{origin:?}");
        assert!(
            error["error"].as_str().unwrap().contains("rigin"),
            "{error}"
        );
    }
    let (status, machines) = common::read_json(app.get("/api/machines")).await;
    assert_eq!((status, machines), (StatusCode::OK, serde_json::json!([])));
}

#[tokio::test]
async fn intergate_renewal_csp_is_limited_to_the_configured_tunnel_listener() {
    use lan_c0d3r::{
        power::WolSender,
        probe::StatusBoard,
        tunnel::settings::{Kind, Settings},
        web::{self, AccessPolicy, AppState, Assets},
    };
    let app = start().await;
    let mut settings = Settings {
        kind: Kind::Intergate,
        dashboard: Some("https://gate.example.com".into()),
        server_host: "gate.example.com".into(),
        server_port: 2222,
        host_key: "SHA256:fixture".into(),
        domain: "gate.example.com".into(),
        subdomain: "coder".into(),
        updated_at: 1,
    };
    app.db.save_tunnel_settings(settings.clone()).await.unwrap();
    let lan = app.client.get(app.url("/")).send().await.unwrap();
    assert!(
        lan.headers()[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap()
            .contains("connect-src 'self';")
    );

    let (wol, _) = WolSender::recording();
    let state = AppState::new(
        app.db.clone(),
        StatusBoard::default(),
        wol,
        app.auth.clone(),
    );
    let router = web::router(
        Assets::new(common::TABLE),
        state,
        AccessPolicy::tunnel("coder.gate.example.com"),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    tokio::spawn(web::serve(listener, router, std::future::pending()));
    let response = app
        .client
        .get(&url)
        .header(header::HOST, "coder.gate.example.com")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let policy = response.headers()[header::CONTENT_SECURITY_POLICY]
        .to_str()
        .unwrap();
    assert!(policy.contains("connect-src 'self' https://gate.example.com/__intergate/renew;"));
    let etag = response.headers()[header::ETAG].clone();
    let wrong = app
        .client
        .get(&url)
        .header(header::HOST, "wrong.gate.example.com")
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status(), StatusCode::FORBIDDEN);

    // Revalidation must update the policy when that same host no longer
    // uses Intergate, even if the embedded HTML bytes are unchanged.
    settings.kind = Kind::Sish;
    settings.dashboard = None;
    app.db.save_tunnel_settings(settings).await.unwrap();
    let response = app
        .client
        .get(&url)
        .header(header::HOST, "coder.gate.example.com")
        .header(header::IF_NONE_MATCH, etag)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
    let policy = response.headers()[header::CONTENT_SECURITY_POLICY]
        .to_str()
        .unwrap();
    assert!(policy.contains("connect-src 'self';"));
    assert!(!policy.contains("/__intergate/renew"));
}
