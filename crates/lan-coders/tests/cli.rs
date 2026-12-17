//! The binary itself: `setup-url`, `totp reset` and `serve` over HTTPS.

mod common;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use lan_coders::auth::{Auth, AuthError, Clock, Via};
use lan_coders::db::Db;
use lan_coders::totp;
use rustls::pki_types::ServerName;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const BIN: &str = env!("CARGO_BIN_EXE_lan-coders");

struct DataDir(PathBuf);

impl DataDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("lan-coders-cli-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        DataDir(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for DataDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A server the test started: killed when the test ends, however it ends, so
/// a failed assertion leaves no process behind.
struct Server(Option<Child>);

impl Server {
    /// Stops it and gives what it printed.
    fn stop(mut self) -> Output {
        let mut child = self.0.take().unwrap();
        child.kill().unwrap();
        child.wait_with_output().unwrap()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(child) = self.0.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn run(dir: &DataDir, args: &[&str], stdin: &str) -> Output {
    let mut child = Command::new(BIN)
        .args(args)
        .arg("--data-dir")
        .arg(dir.path())
        .env("LAN_CODERS_LOG", "info")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// The tokens of the setup links a command printed.
fn tokens(output: &str) -> Vec<String> {
    output
        .split_whitespace()
        .filter_map(|word| {
            word.split_once("/#/setup/")
                .map(|(_, token)| token.to_string())
        })
        .collect()
}

fn fingerprint(output: &str) -> String {
    output
        .split_whitespace()
        .find(|word| word.len() == 95 && word.matches(':').count() == 31)
        .unwrap_or_else(|| panic!("no fingerprint in {output}"))
        .to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn setup_url_and_totp_reset() {
    let dir = DataDir::new("setup");
    let first = run(&dir, &["setup-url", "--listen", "127.0.0.1:18443"], "");
    let printed = text(&first);
    assert!(first.status.success(), "{printed}");
    let first_tokens = tokens(&printed);
    assert_eq!(first_tokens.len(), 1, "{printed}");
    assert!(printed.contains(&format!(
        "https://127.0.0.1:18443/#/setup/{}",
        first_tokens[0]
    )));
    let print = fingerprint(&printed);
    #[cfg(unix)]
    for file in [lan_coders::tls::CERT_FILE, lan_coders::tls::KEY_FILE] {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.path().join(file))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "{file}");
    }

    // A new link replaces the old one; the certificate stays.
    let second = run(&dir, &["setup-url", "--listen", "127.0.0.1:18443"], "");
    let printed = text(&second);
    let token = tokens(&printed).pop().unwrap();
    assert_ne!(token, first_tokens[0]);
    assert_eq!(fingerprint(&printed), print);

    let db = Db::open(dir.path()).unwrap();
    let auth = Auth::new(db.clone(), Clock::default(), "t");
    assert!(matches!(
        auth.claim_setup(&first_tokens[0]).await,
        Err(AuthError::BadSetupLink)
    ));
    let session = auth.claim_setup(&token).await.unwrap();
    let secret = auth.setup_enrollment(&session).await.unwrap().secret;
    let code = totp::code(&secret, totp::step_at(auth.now()));
    auth.confirm_setup(&session, &code, "phone", Via::Lan)
        .await
        .unwrap();

    let refused = run(&dir, &["setup-url"], "");
    assert!(!refused.status.success());
    assert!(text(&refused).contains("totp reset"), "{}", text(&refused));

    // totp reset asks first.
    let declined = run(&dir, &["totp", "reset"], "no\n");
    assert!(!declined.status.success());
    assert!(
        text(&declined).contains("every device (1)"),
        "{}",
        text(&declined)
    );
    assert!(auth.is_set_up().await.unwrap());
    let reset = run(&dir, &["totp", "reset"], "yes\n");
    let printed = text(&reset);
    assert!(reset.status.success(), "{printed}");
    assert!(printed.contains("1 device(s) signed out"), "{printed}");
    // It links to where serve last listened: setup-url's --listen is not stored.
    assert!(printed.contains(":8443/#/setup/"), "{printed}");
    assert!(!auth.is_set_up().await.unwrap());
    let again = run(&dir, &["totp", "reset", "--yes"], "");
    assert!(again.status.success(), "{}", text(&again));
    assert_eq!(tokens(&text(&again)).len(), 2, "{}", text(&again));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn serve_answers_over_https_and_never_logs_the_link() {
    let dir = DataDir::new("serve");
    let port = {
        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        probe.local_addr().unwrap().port()
    };
    let listen = format!("127.0.0.1:{port}");
    // The same names as serve: a name serve adds renews the certificate.
    let printed = text(&run(
        &dir,
        &["setup-url", "--listen", &listen, "--name", "gate.test"],
        "",
    ));
    let token = tokens(&printed).pop().unwrap();

    let server = Server(Some(
        Command::new(BIN)
            .args([
                "serve",
                "--listen",
                &listen,
                "--name",
                "gate.test",
                "--data-dir",
            ])
            .arg(dir.path())
            .env("LAN_CODERS_LOG", "debug")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    ));
    let started = Instant::now();
    let stream = loop {
        match TcpStream::connect(("127.0.0.1", port)).await {
            Ok(stream) => break stream,
            Err(_) if started.elapsed() < Duration::from_secs(20) => {
                tokio::time::sleep(Duration::from_millis(50)).await
            }
            Err(error) => panic!("serve never listened: {error}"),
        }
    };

    // Trust exactly the certificate setup-url printed the fingerprint of.
    let pem = std::fs::read(dir.path().join(lan_coders::tls::CERT_FILE)).unwrap();
    let cert =
        <rustls::pki_types::CertificateDer as rustls::pki_types::pem::PemObject>::from_pem_slice(
            &pem,
        )
        .unwrap();
    assert_eq!(lan_coders::tls::fingerprint(&cert), fingerprint(&printed));
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert).unwrap();
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let mut stream = tokio_rustls::TlsConnector::from(Arc::new(config))
        .connect(ServerName::try_from("localhost").unwrap(), stream)
        .await
        .unwrap();
    let request = format!(
        "POST /api/auth/setup/claim HTTP/1.1\r\nHost: gate.test:{port}\r\nOrigin: https://gate.test:{port}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{{\"token\":\"{token}\"}}",
        token.len() + 12
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
    assert!(
        response.contains("set-cookie: __Host-lan-coders-setup="),
        "{response}"
    );

    let output = server.stop();
    let log = text(&output);
    assert!(log.contains("listening (HTTPS)"), "{log}");
    assert!(log.contains("setup link used"), "{log}");
    assert!(!log.contains(&token), "the token reached the log: {log}");
    let session = response
        .split("__Host-lan-coders-setup=")
        .nth(1)
        .and_then(|rest| rest.split(';').next())
        .unwrap();
    assert!(!log.contains(session), "the setup cookie reached the log");
}
