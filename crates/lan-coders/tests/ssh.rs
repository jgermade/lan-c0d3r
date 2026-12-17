//! The SSH client against a test SSH server: host keys, authentication,
//! commands and scripts.

mod common;

use std::time::Duration;

use common::sshd::{TestSshd, USER};
use lan_coders::keys;
use lan_coders::remote::{ADD_AUTHORIZED_KEY, RemoteCommand, Script};
use lan_coders::ssh::{self, MAX_OUTPUT, SshError};

const TIMEOUT: Duration = Duration::from_secs(10);

fn line_for(key: &russh::keys::PrivateKey, from: &str) -> String {
    keys::authorized_keys_line(key.public_key(), from.parse().unwrap(), "0123456789ab", 1)
}

#[tokio::test]
async fn scanning_shows_the_host_key() {
    let sshd = TestSshd::start("scan").await;
    let key = ssh::scan_host_key("127.0.0.1", sshd.port).await.unwrap();
    assert_eq!(keys::fingerprint(&key), keys::fingerprint(&sshd.host_key()));
    assert!(sshd.commands.lock().unwrap().is_empty(), "nothing ran");
}

#[tokio::test]
async fn keys_are_refused_until_their_line_is_added() {
    let sshd = TestSshd::start("refused").await;
    let key = keys::generate();
    let pinned = sshd.host_key();

    let error = ssh::connect("127.0.0.1", sshd.port, USER, &pinned, &key)
        .await
        .err()
        .unwrap();
    assert!(matches!(error, SshError::KeyRefused), "{error}");

    // A line for another address does not let it in either.
    sshd.authorize(&line_for(&key, "10.9.9.9"));
    let error = ssh::connect("127.0.0.1", sshd.port, USER, &pinned, &key)
        .await
        .err()
        .unwrap();
    assert!(matches!(error, SshError::KeyRefused), "{error}");

    sshd.authorize(&line_for(&key, "127.0.0.1"));
    let session = ssh::connect("127.0.0.1", sshd.port, USER, &pinned, &key)
        .await
        .unwrap();
    let output = session
        .exec(
            &RemoteCommand::program("echo").arg("it's me").unwrap(),
            None,
            TIMEOUT,
        )
        .await
        .unwrap();
    assert!(output.success());
    assert_eq!(output.stdout_text(), "it's me\n");
    session.close().await;
}

#[tokio::test]
async fn a_changed_host_key_is_refused() {
    let sshd = TestSshd::start("changed").await;
    let key = keys::generate();
    sshd.authorize(&line_for(&key, "127.0.0.1"));
    let pinned = sshd.host_key();
    ssh::connect("127.0.0.1", sshd.port, USER, &pinned, &key)
        .await
        .unwrap()
        .close()
        .await;

    let impostor = keys::generate();
    sshd.change_host_key(impostor.clone());
    let error = ssh::connect("127.0.0.1", sshd.port, USER, &pinned, &key)
        .await
        .err()
        .unwrap();
    match error {
        SshError::HostKeyChanged { offered } => {
            assert_eq!(
                keys::fingerprint(&offered),
                keys::fingerprint(impostor.public_key())
            );
        }
        other => panic!("{other}"),
    }
    assert_eq!(
        sshd.commands.lock().unwrap().len(),
        0,
        "nothing ran on the impostor"
    );
}

#[tokio::test]
async fn commands_get_stdin_and_report_status_and_stderr() {
    let sshd = TestSshd::start("exec").await;
    let key = keys::generate();
    sshd.authorize(&line_for(&key, "127.0.0.1"));
    let session = ssh::connect("127.0.0.1", sshd.port, USER, &sshd.host_key(), &key)
        .await
        .unwrap();

    let output = session
        .exec(&RemoteCommand::program("cat"), Some(b"from stdin"), TIMEOUT)
        .await
        .unwrap();
    assert_eq!(output.stdout_text(), "from stdin");

    let failing = RemoteCommand::program("sh")
        .flag("-c")
        .arg("echo oops >&2; exit 3")
        .unwrap();
    let output = session.exec(&failing, None, TIMEOUT).await.unwrap();
    assert_eq!(output.status, Some(3));
    assert_eq!(output.stderr_summary(), "oops");

    let big = RemoteCommand::program("head")
        .flag("-c")
        .flag("1500000")
        .arg("/dev/zero")
        .unwrap();
    let output = session.exec(&big, None, TIMEOUT).await.unwrap();
    assert!(output.truncated);
    assert_eq!(output.stdout.len(), MAX_OUTPUT);

    let slow = RemoteCommand::program("sleep").flag("5");
    let error = session
        .exec(&slow, None, Duration::from_millis(200))
        .await
        .err()
        .unwrap();
    assert!(matches!(error, SshError::Timeout(_)), "{error}");
    session.close().await;
}

#[tokio::test]
async fn scripts_edit_the_real_file() {
    let sshd = TestSshd::start("script").await;
    let key = keys::generate();
    let line = line_for(&key, "127.0.0.1");
    sshd.authorize(&line);
    let session = ssh::connect("127.0.0.1", sshd.port, USER, &sshd.host_key(), &key)
        .await
        .unwrap();

    let other = line_for(&keys::generate(), "127.0.0.1");
    let output = session
        .run_script(
            &Script::new(ADD_AUTHORIZED_KEY, &[&other]).unwrap(),
            TIMEOUT,
        )
        .await
        .unwrap();
    assert_eq!(
        (output.status, output.stdout_text().as_str()),
        (Some(0), "added=1\n")
    );
    assert_eq!(sshd.authorized_keys(), format!("{line}\n{other}\n"));
    session.close().await;
}

#[tokio::test]
async fn unreachable_machines_fail_fast() {
    let port = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let error = ssh::scan_host_key("127.0.0.1", port).await.err().unwrap();
    assert!(matches!(error, SshError::Unreachable(_)), "{error}");
    let error = ssh::scan_host_key("no-such-host.invalid", 22)
        .await
        .err()
        .unwrap();
    assert!(matches!(error, SshError::Unresolved(_)), "{error}");
}
