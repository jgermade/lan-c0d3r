//! The LAN listener over real TLS: the certificate `serve` makes, TLS 1.3,
//! and the LAN's Host check (STACK.md, security invariants 1 and 8).

mod common;

use std::sync::Arc;

use lan_coders::auth::{Auth, Clock};
use lan_coders::db::{self, Db};
use lan_coders::power::WolSender;
use lan_coders::probe::StatusBoard;
use lan_coders::tls::{self, TlsListener};
use lan_coders::web::{self, AccessPolicy, AppState, Assets};
use rustls::pki_types::ServerName;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsConnector;

struct Server {
    address: std::net::SocketAddr,
    cert: tls::ServerCert,
    dir: std::path::PathBuf,
}

async fn start(tag: &str) -> Server {
    let dir = std::env::temp_dir().join(format!("lan-coders-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db = Db::open_in_memory().unwrap();
    let names = vec![
        "pi".to_string(),
        "pi.local".to_string(),
        "localhost".to_string(),
    ];
    let addresses = ["127.0.0.1".parse().unwrap()];
    let cert = tls::load_or_create(&db, &dir, &names, &addresses, db::unix_now(), true)
        .await
        .unwrap();
    let auth = Auth::new(db.clone(), Clock::default(), "pi");
    let (wol, _) = WolSender::recording();
    let state = AppState::new(db, StatusBoard::default(), wol, auth);
    let router = web::router(
        Assets::new(common::TABLE),
        state,
        AccessPolicy::lan(&names[..2]),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let listener = TlsListener::new(listener, tls::server_config(&cert).unwrap()).unwrap();
    tokio::spawn(web::serve(listener, router, std::future::pending()));
    Server { address, cert, dir }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A client that trusts only this server's certificate.
fn connector(server: &Server) -> TlsConnector {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(server.cert.cert.clone()).unwrap();
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    TlsConnector::from(Arc::new(config))
}

/// Sends a GET over TLS for `name`, with `host` as the Host header; returns
/// the response's status line and body.
async fn get(server: &Server, name: &str, host: &str, path: &str) -> (String, String) {
    let stream = TcpStream::connect(server.address).await.unwrap();
    let mut stream = connector(server)
        .connect(ServerName::try_from(name.to_string()).unwrap(), stream)
        .await
        .unwrap();
    let request = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    let (head, body) = response.split_once("\r\n\r\n").unwrap();
    (head.lines().next().unwrap().to_string(), body.to_string())
}

#[tokio::test]
async fn the_lan_listener_speaks_tls_with_its_own_certificate() {
    let server = start("tls-ok").await;
    let port = server.address.port();
    for (name, host) in [
        ("pi.local", format!("pi.local:{port}")),
        ("localhost", format!("localhost:{port}")),
        ("127.0.0.1", format!("127.0.0.1:{port}")),
        ("pi.local", format!("192.168.1.20:{port}")),
    ] {
        let (status, body) = get(&server, name, &host, "/api/auth").await;
        assert_eq!(status, "HTTP/1.1 200 OK", "{host}: {body}");
        assert!(body.contains(r#""state":"setup""#), "{body}");
    }
    // A name the server does not answer to is refused, even over TLS.
    let (status, _) = get(
        &server,
        "pi.local",
        &format!("evil.example:{port}"),
        "/api/auth",
    )
    .await;
    assert_eq!(status, "HTTP/1.1 403 Forbidden");
    // And the API needs a device.
    let (status, _) = get(
        &server,
        "pi.local",
        &format!("pi.local:{port}"),
        "/api/machines",
    )
    .await;
    assert_eq!(status, "HTTP/1.1 401 Unauthorized");
}

#[tokio::test]
async fn names_outside_the_certificate_and_plain_http_fail() {
    let server = start("tls-bad").await;
    let stream = TcpStream::connect(server.address).await.unwrap();
    let refused = connector(&server)
        .connect(ServerName::try_from("other.local").unwrap(), stream)
        .await;
    assert!(
        refused.is_err(),
        "the certificate does not cover other.local"
    );

    // Plain HTTP gets no HTTP answer.
    let mut stream = TcpStream::connect(server.address).await.unwrap();
    stream
        .write_all(b"GET /api/auth HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await
        .unwrap();
    let mut response = Vec::new();
    let _ = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        stream.read_to_end(&mut response),
    )
    .await;
    assert!(!response.starts_with(b"HTTP/"), "{response:?}");

    // A slow client does not stop others from connecting.
    let _idle = TcpStream::connect(server.address).await.unwrap();
    let port = server.address.port();
    let (status, _) = get(
        &server,
        "localhost",
        &format!("localhost:{port}"),
        "/api/health",
    )
    .await;
    assert_eq!(status, "HTTP/1.1 200 OK");
}
