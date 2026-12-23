//! A small SSH server for tests, standing in for a machine's sshd.
//!
//! It reads `authorized_keys` from its own temporary HOME on every attempt,
//! as OpenSSH does, honors `from="…"`, and runs exec requests with a real
//! `sh -c`, with HOME set to that directory. So the code under test edits a
//! real file and runs real scripts. tmux gets a server of its own, with its
//! socket in that HOME.
//!
//! A command asked for with a PTY runs under `script`, which gives it a real
//! terminal of the size asked for. Later window changes are only recorded:
//! `script` cannot pass them on.

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use lan_c0d3r::keys;
use russh::keys::{PrivateKey, PublicKey};
use russh::server::{self, Auth, Msg, Session};
use russh::{Channel, ChannelId};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::process::ChildStdin;
use tokio::sync::oneshot;

pub const USER: &str = "coder";
pub const TEST_PASSWORD: &str = "fixture-only passphrase \\ \" !";

pub struct TestSshd {
    pub port: u16,
    pub home: PathBuf,
    pub password_attempts: Arc<AtomicUsize>,
    config: Arc<Mutex<Arc<server::Config>>>,
    /// Every command it was asked to run.
    pub commands: Arc<Mutex<Vec<String>>>,
    /// Every terminal size asked for, with a PTY or a window change:
    /// `(term, cols, rows)`.
    pub sizes: Arc<Mutex<Vec<(String, u32, u32)>>>,
    task: Option<tokio::task::JoinHandle<()>>,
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
        Self::start_with(name, "/bin/sh", false).await
    }

    pub async fn start_with(name: &str, shell: &str, password_enabled: bool) -> Self {
        let shell = shell.to_string();
        let password_attempts = Arc::new(AtomicUsize::new(0));
        let shared_attempts = Arc::clone(&password_attempts);
        let home =
            std::env::temp_dir().join(format!("lan-c0d3r-sshd-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let config = Arc::new(Mutex::new(config(keys::generate())));
        let commands = Arc::new(Mutex::new(Vec::new()));
        let sizes = Arc::new(Mutex::new(Vec::new()));

        let (shared_config, shared_commands, shared_sizes, shared_home) = (
            Arc::clone(&config),
            Arc::clone(&commands),
            Arc::clone(&sizes),
            home.clone(),
        );
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, peer)) = listener.accept().await else {
                    return;
                };
                let handler = Connection {
                    home: shared_home.clone(),
                    shell: shell.clone(),
                    password_enabled,
                    password_attempts: Arc::clone(&shared_attempts),
                    peer: peer.ip(),
                    stdins: HashMap::new(),
                    ptys: HashMap::new(),
                    kills: HashMap::new(),
                    commands: Arc::clone(&shared_commands),
                    sizes: Arc::clone(&shared_sizes),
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
            password_attempts,
            config,
            commands,
            sizes,
            task: Some(task),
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
    /// Aborts the accept task and waits for its listener to close before returning.
    #[allow(dead_code)]
    pub async fn stop(mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
    }
}

impl Drop for TestSshd {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
        // The tmux server outlives the connections that started it.
        let _ = std::process::Command::new("tmux")
            .arg("kill-server")
            .env("TMUX_TMPDIR", &self.home)
            .stderr(std::process::Stdio::null())
            .status();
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
    shell: String,
    password_enabled: bool,
    password_attempts: Arc<AtomicUsize>,
    peer: IpAddr,
    stdins: HashMap<ChannelId, ChildStdin>,
    /// The PTY asked for on a channel: `(term, cols, rows)`.
    ptys: HashMap<ChannelId, (String, u32, u32)>,
    /// Dropping one kills the channel's command, as closing the channel
    /// (or the connection) does with OpenSSH.
    kills: HashMap<ChannelId, oneshot::Sender<()>>,
    commands: Arc<Mutex<Vec<String>>>,
    sizes: Arc<Mutex<Vec<(String, u32, u32)>>>,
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

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        self.password_attempts.fetch_add(1, Ordering::SeqCst);
        Ok(
            if self.password_enabled && user == USER && password == TEST_PASSWORD {
                Auth::Accept
            } else {
                Auth::reject()
            },
        )
    }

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

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host_to_connect: &str,
        port_to_connect: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: server::ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        if host_to_connect != "127.0.0.1" || port_to_connect != 5900 {
            reply
                .reject(russh::ChannelOpenFailure::AdministrativelyProhibited)
                .await;
            return Ok(());
        }
        reply.accept().await;
        tokio::spawn(async move {
            let mut channel = channel;
            let _ = channel.data(&b"RFB 003.008\n"[..]).await;
            while let Some(msg) = channel.wait().await {
                match msg {
                    russh::ChannelMsg::Data { data } => {
                        if channel.data(&data[..]).await.is_err() {
                            break;
                        }
                    }
                    russh::ChannelMsg::Eof | russh::ChannelMsg::Close => break,
                    _ => {}
                }
            }
            let _ = channel.close().await;
        });
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn pty_request(
        &mut self,
        channel: ChannelId,
        term: &str,
        cols: u32,
        rows: u32,
        _pix_width: u32,
        _pix_height: u32,
        _modes: &[(russh::Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let size = (term.to_string(), cols, rows);
        self.sizes.lock().unwrap().push(size.clone());
        self.ptys.insert(channel, size);
        session.channel_success(channel)?;
        Ok(())
    }

    async fn window_change_request(
        &mut self,
        channel: ChannelId,
        cols: u32,
        rows: u32,
        _pix_width: u32,
        _pix_height: u32,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        let term = self.ptys.get(&channel).map(|pty| pty.0.clone());
        self.sizes
            .lock()
            .unwrap()
            .push((term.unwrap_or_default(), cols, rows));
        Ok(())
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.exec_request(channel, b"sh", session).await
    }

    async fn subsystem_request(
        &mut self,
        channel: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if name == "sftp" && Path::new("/usr/lib/openssh/sftp-server").exists() {
            return self
                .exec_request(
                    channel,
                    br#"exec /usr/lib/openssh/sftp-server -d "$HOME""#,
                    session,
                )
                .await;
        }
        session.channel_failure(channel)?;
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
        let mut child = spawn(&command, &self.home, &self.shell, self.ptys.get(&channel));
        self.stdins.insert(channel, child.stdin.take().unwrap());
        let (kill, killed) = oneshot::channel();
        self.kills.insert(channel, kill);
        session.channel_success(channel)?;
        let handle = session.handle();
        let (stdout, stderr) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
        tokio::spawn(async move {
            let streams = async {
                tokio::join!(
                    forward(stdout, |chunk| handle.data(channel, chunk)),
                    forward(stderr, |chunk| handle.extended_data(channel, 1, chunk)),
                );
                child.wait().await.ok()
            };
            let status = tokio::select! {
                status = streams => status,
                _ = killed => return,
            };
            let code = status.and_then(|status| status.code()).unwrap_or(255);
            let _ = handle.exit_status_request(channel, code as u32).await;
            let _ = handle.eof(channel).await;
            let _ = handle.close(channel).await;
        });
        Ok(())
    }

    async fn channel_close(
        &mut self,
        channel: ChannelId,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.kills.remove(&channel);
        self.stdins.remove(&channel);
        self.ptys.remove(&channel);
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

/// Sends what `stream` gives, chunk by chunk, as it comes.
async fn forward<F, Fut, E>(mut stream: impl AsyncRead + Unpin, send: F)
where
    F: Fn(Vec<u8>) -> Fut,
    Fut: Future<Output = Result<(), E>>,
{
    let mut buffer = vec![0; 16 * 1024];
    while let Ok(read @ 1..) = stream.read(&mut buffer).await {
        if send(buffer[..read].to_vec()).await.is_err() {
            return;
        }
    }
}

/// Runs `command` as the machine's shell would. With a PTY, under
/// `script`, which gives it a terminal of that size.
fn spawn(
    command: &str,
    home: &Path,
    shell: &str,
    pty: Option<&(String, u32, u32)>,
) -> tokio::process::Child {
    let mut process = match pty {
        None => {
            let mut process = tokio::process::Command::new(shell);
            process.arg("-c").arg(command);
            process
        }
        Some((_, cols, rows)) => {
            let inner = format!("stty cols {cols} rows {rows}; {command}");
            let mut process = tokio::process::Command::new("script");
            if cfg!(target_os = "macos") {
                process.args(["-q", "/dev/null", "sh", "-c", &inner]);
            } else {
                process.args(["-qec", &inner, "/dev/null"]);
            }
            process
        }
    };
    process.env_clear();
    if let Some((term, ..)) = pty {
        process.env("TERM", term);
    }
    process
        .env("HOME", home)
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("USER", USER)
        .env("SHELL", shell)
        .env("TMUX_TMPDIR", home)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap()
}
