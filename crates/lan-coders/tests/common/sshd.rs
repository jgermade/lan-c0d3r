//! A small SSH server for tests, standing in for a machine's sshd.
//!
//! It reads `authorized_keys` from its own temporary HOME on every attempt,
//! as OpenSSH does, honors `from="…"`, and runs exec requests with a real
//! `sh -c`, with HOME set to that directory. So the code under test edits a
//! real file and runs real scripts.

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use lan_coders::keys;
use russh::keys::{PrivateKey, PublicKey};
use russh::server::{self, Auth, Msg, Session};
use russh::{Channel, ChannelId};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio::process::ChildStdin;

pub const USER: &str = "coder";

pub struct TestSshd {
    pub port: u16,
    pub home: PathBuf,
    config: Arc<Mutex<Arc<server::Config>>>,
    /// Every command it was asked to run.
    pub commands: Arc<Mutex<Vec<String>>>,
    task: tokio::task::JoinHandle<()>,
}

fn config(host_key: PrivateKey) -> Arc<server::Config> {
    Arc::new(server::Config {
        keys: vec![host_key],
        auth_rejection_time: std::time::Duration::ZERO,
        auth_rejection_time_initial: Some(std::time::Duration::ZERO),
        inactivity_timeout: Some(std::time::Duration::from_secs(30)),
        ..Default::default()
    })
}

impl TestSshd {
    pub async fn start(name: &str) -> Self {
        let home =
            std::env::temp_dir().join(format!("lan-coders-sshd-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let config = Arc::new(Mutex::new(config(keys::generate())));
        let commands = Arc::new(Mutex::new(Vec::new()));

        let (shared_config, shared_commands, shared_home) =
            (Arc::clone(&config), Arc::clone(&commands), home.clone());
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, peer)) = listener.accept().await else {
                    return;
                };
                let handler = Connection {
                    home: shared_home.clone(),
                    peer: peer.ip(),
                    stdins: HashMap::new(),
                    commands: Arc::clone(&shared_commands),
                };
                let config = Arc::clone(&shared_config.lock().unwrap());
                tokio::spawn(async move {
                    if let Ok(running) = server::run_stream(config, stream, handler).await {
                        let _ = running.await;
                    }
                });
            }
        });
        TestSshd {
            port,
            home,
            config,
            commands,
            task,
        }
    }

    pub fn host_key(&self) -> PublicKey {
        self.config.lock().unwrap().keys[0].public_key().clone()
    }

    /// Later connections see this host key instead.
    pub fn change_host_key(&self, key: PrivateKey) {
        *self.config.lock().unwrap() = config(key);
    }

    pub fn authorized_keys_path(&self) -> PathBuf {
        self.home.join(".ssh/authorized_keys")
    }

    pub fn authorized_keys(&self) -> String {
        std::fs::read_to_string(self.authorized_keys_path()).unwrap_or_default()
    }

    pub fn authorize(&self, line: &str) {
        std::fs::create_dir_all(self.home.join(".ssh")).unwrap();
        let mut content = self.authorized_keys();
        content.push_str(line);
        content.push('\n');
        std::fs::write(self.authorized_keys_path(), content).unwrap();
    }
}

impl Drop for TestSshd {
    fn drop(&mut self) {
        self.task.abort();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

/// Whether one `authorized_keys` line lets `key` in from `peer`.
fn line_allows(line: &str, key: &PublicKey, peer: IpAddr) -> bool {
    let fields: Vec<&str> = line.split_whitespace().collect();
    let (options, blob) = match fields.as_slice() {
        [algorithm, blob, ..] if algorithm.starts_with("ssh-") => ("", *blob),
        [options, _algorithm, blob, ..] => (*options, *blob),
        _ => return false,
    };
    if blob != keys::key_blob(key) {
        return false;
    }
    options
        .split(',')
        .all(|option| match option.strip_prefix("from=") {
            Some(patterns) => patterns
                .trim_matches('"')
                .split(',')
                .any(|pattern| pattern == peer.to_string()),
            None => true,
        })
}

struct Connection {
    home: PathBuf,
    peer: IpAddr,
    stdins: HashMap<ChannelId, ChildStdin>,
    commands: Arc<Mutex<Vec<String>>>,
}

impl Connection {
    fn allows(&self, user: &str, key: &PublicKey) -> bool {
        let content =
            std::fs::read_to_string(self.home.join(".ssh/authorized_keys")).unwrap_or_default();
        user == USER
            && content
                .lines()
                .any(|line| line_allows(line, key, self.peer))
    }
}

impl server::Handler for Connection {
    type Error = russh::Error;

    async fn auth_publickey_offered(
        &mut self,
        user: &str,
        offer: server::PublicKeyOffer<'_>,
    ) -> Result<Auth, Self::Error> {
        Ok(if self.allows(user, offer.public_key) {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: server::VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        Ok(if self.allows(user, key.public_key) {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    async fn channel_open_session(
        &mut self,
        _channel: Channel<Msg>,
        reply: server::ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let command = String::from_utf8_lossy(data).into_owned();
        self.commands.lock().unwrap().push(command.clone());
        let mut child = spawn(&command, &self.home);
        self.stdins.insert(channel, child.stdin.take().unwrap());
        session.channel_success(channel)?;
        let handle = session.handle();
        tokio::spawn(async move {
            let output = child.wait_with_output().await.unwrap();
            let _ = handle.data(channel, output.stdout).await;
            let _ = handle.extended_data(channel, 1, output.stderr).await;
            let _ = handle
                .exit_status_request(channel, output.status.code().unwrap_or(255) as u32)
                .await;
            let _ = handle.eof(channel).await;
            let _ = handle.close(channel).await;
        });
        Ok(())
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        if let Some(stdin) = self.stdins.get_mut(&channel) {
            let _ = stdin.write_all(data).await;
        }
        Ok(())
    }

    async fn channel_eof(
        &mut self,
        channel: ChannelId,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.stdins.remove(&channel);
        Ok(())
    }
}

fn spawn(command: &str, home: &Path) -> tokio::process::Child {
    tokio::process::Command::new("sh")
        .arg("-c")
        .arg(command)
        .env_clear()
        .env("HOME", home)
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("USER", USER)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap()
}
