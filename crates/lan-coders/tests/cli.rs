//! The binary itself: `setup-url`, `totp reset`, `serve` over HTTPS (and as
//! systemd starts it), `remove-machines`, and data directories of other
//! users.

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
    let notify = NotifySocket::new(&dir);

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
            // As systemd starts it (Type=notify), with its output in the journal.
            .env("NOTIFY_SOCKET", notify.path())
            .env("JOURNAL_STREAM", "8:4242")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    ));
    let stream = if cfg!(target_os = "linux") {
        assert_eq!(notify.wait(), "READY=1");
        // Ready means listening.
        TcpStream::connect(("127.0.0.1", port)).await.unwrap()
    } else {
        let started = Instant::now();
        loop {
            match TcpStream::connect(("127.0.0.1", port)).await {
                Ok(stream) => break stream,
                Err(_) if started.elapsed() < Duration::from_secs(20) => {
                    tokio::time::sleep(Duration::from_millis(50)).await
                }
                Err(error) => panic!("serve never listened: {error}"),
            }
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
    // Not a terminal: no colours. The journal stamps lines itself.
    assert!(!log.contains('\x1b'), "colours in the log: {log}");
    assert!(
        !log.lines().any(|line| line.starts_with("20")),
        "timestamps in the journal: {log}"
    );
    assert!(log.contains("setup link used"), "{log}");
    assert!(!log.contains(&token), "the token reached the log: {log}");
    let session = response
        .split("__Host-lan-coders-setup=")
        .nth(1)
        .and_then(|rest| rest.split(';').next())
        .unwrap();
    assert!(!log.contains(session), "the setup cookie reached the log");
}

/// systemd's notification socket, as `Type=notify` gives a service.
struct NotifySocket {
    path: PathBuf,
    #[cfg(unix)]
    socket: std::os::unix::net::UnixDatagram,
}

impl NotifySocket {
    fn new(dir: &DataDir) -> Self {
        let path = dir.path().join("notify.sock");
        let _ = std::fs::remove_file(&path);
        #[cfg(unix)]
        let socket = std::os::unix::net::UnixDatagram::bind(&path).unwrap();
        #[cfg(unix)]
        socket
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        NotifySocket {
            path,
            #[cfg(unix)]
            socket,
        }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    /// The next message, or a panic after 20 s.
    #[cfg(unix)]
    fn wait(&self) -> String {
        let mut buffer = [0; 256];
        let read = self
            .socket
            .recv(&mut buffer)
            .expect("serve never told systemd it was ready");
        String::from_utf8_lossy(&buffer[..read]).into_owned()
    }

    #[cfg(not(unix))]
    fn wait(&self) -> String {
        unreachable!("systemd runs on Linux")
    }
}

/// Run as root, a command would leave files the service's user cannot
/// read; so a data directory that belongs to another user is refused
/// before anything is written there, by every command, with the command to
/// run instead.
#[cfg(target_os = "linux")]
#[test]
fn a_data_directory_of_another_user_is_refused() {
    use std::os::unix::fs::MetadataExt;

    let root = std::fs::metadata("/proc/self").unwrap().uid() == 0;
    let owned = DataDir::new("owner");
    // As root, a directory of nobody's; as anyone else, one of root's.
    let dir = if root {
        std::fs::create_dir_all(owned.path()).unwrap();
        std::os::unix::fs::chown(owned.path(), Some(65534), Some(65534)).unwrap();
        owned.path().to_path_buf()
    } else {
        PathBuf::from("/")
    };
    for args in [
        &["setup-url"][..],
        &["totp", "reset", "--yes"],
        &["remove-machines", "--yes"],
        &["serve", "--listen", "127.0.0.1:1"],
    ] {
        let output = Command::new(BIN)
            .args(args)
            .arg("--data-dir")
            .arg(&dir)
            .output()
            .unwrap();
        let printed = text(&output);
        assert!(!output.status.success(), "{args:?}: {printed}");
        assert!(printed.contains("belongs to the user"), "{printed}");
        let again = format!("lan-coders {} --data-dir {}", args.join(" "), dir.display());
        assert!(
            printed.contains("sudo -u ") && printed.trim_end().ends_with(&again),
            "{printed}"
        );
    }
    if root {
        let left: Vec<_> = std::fs::read_dir(&dir).unwrap().collect();
        assert!(left.is_empty(), "files were made: {left:?}");
    }
}

/// `setup.sh uninstall --purge`: each machine's line goes, then the machine;
/// one that cannot be reached stays, and the command fails naming it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remove_machines_takes_lines_out_and_keeps_what_it_cannot_reach() {
    use common::enroll::{machine_named, ready_named};
    use common::sshd::TestSshd;
    use reqwest::{Method, StatusCode};

    let dir = DataDir::new("remove");
    let app = common::start_in(dir.path()).await;
    let up = TestSshd::start("remove-up").await;
    let down = TestSshd::start("remove-down").await;
    let reached = ready_named(&app, &up, "reached").await;
    let asleep = ready_named(&app, &down, "asleep").await;
    // Added, but its SSH set-up never finished: lan-coders cannot log in.
    let unfinished = machine_named(&app, &up, "unfinished").await;
    up.authorize(
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOwnUsersOwnKeyStaysPutxxxxxxxxxxxxxxxxxxxx me@laptop",
    );
    drop(down);
    let exists = |id: i64| {
        let app = &app;
        async move {
            let (status, _) = app
                .json(Method::GET, &format!("/api/machines/{id}"), None)
                .await;
            status == StatusCode::OK
        }
    };

    let declined = run(&dir, &["remove-machines"], "no\n");
    assert!(!declined.status.success());
    assert!(
        text(&declined).contains("3 machine(s)"),
        "{}",
        text(&declined)
    );
    assert!(exists(reached).await && exists(asleep).await && exists(unfinished).await);
    assert_eq!(up.authorized_keys().lines().count(), 2);

    let output = run(&dir, &["remove-machines", "--yes"], "");
    let printed = text(&output);
    assert!(!output.status.success(), "{printed}");
    assert!(
        printed.contains("reached: its line is removed, and the machine."),
        "{printed}"
    );
    assert!(printed.contains("unfinished: removed."), "{printed}");
    assert!(printed.contains("asleep: not reached"), "{printed}");
    assert!(
        printed.contains("1 machine(s) could not be reached and stay: asleep (lan-coders:"),
        "{printed}"
    );
    let left: Vec<String> = up.authorized_keys().lines().map(str::to_string).collect();
    assert_eq!(left.len(), 1, "{left:?}");
    assert!(left[0].ends_with("me@laptop"));
    assert!(!exists(reached).await);
    assert!(!exists(unfinished).await);
    assert!(exists(asleep).await, "the one not reached stays");

    // Nothing left that it can reach: deleting the last one by hand, a run
    // after it has nothing to do.
    app.json(Method::DELETE, &format!("/api/machines/{asleep}"), None)
        .await;
    let output = run(&dir, &["remove-machines"], "");
    assert!(output.status.success(), "{}", text(&output));
    assert!(text(&output).contains("No machines to remove."));
}
