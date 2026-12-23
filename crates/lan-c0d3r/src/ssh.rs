//! The SSH client: every connection to a machine goes through here.
//!
//! A connection is made only to a machine whose host key the user pinned,
//! using its own key pair, except for explicitly authorized one-time password
//! enrollment (STACK.md, invariant 10). Scanning stops before authenticating.

use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use russh::client::{self, Handle};
use russh::keys::{PrivateKey, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate};
use russh::{ChannelMsg, ChannelReadHalf, ChannelWriteHalf, Disconnect, Pty, SshId};
use tokio::net::TcpStream;

use crate::net;
use crate::remote::{RemoteCommand, Script};

/// TCP connection, key exchange and authentication, together.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Each stream of a command's output is kept up to this size.
pub const MAX_OUTPUT: usize = 1 << 20;
/// The terminal type the browser's terminal (xterm.js) emulates.
pub const TERM: &str = "xterm-256color";
const TERMINAL_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug)]
pub enum SshError {
    /// The host name does not resolve.
    Unresolved(String),
    /// No TCP connection (refused, unreachable, timed out).
    Unreachable(String),
    /// A step took too long.
    Timeout(&'static str),
    /// The machine showed a host key other than the pinned one. Boxed: a key
    /// is large, and every `Result` with an `SshError` would carry its size.
    HostKeyChanged { offered: Box<PublicKey> },
    /// The machine refused the key: its line is not in `authorized_keys`, or
    /// its `from=` does not match the gateway's address.
    KeyRefused,
    /// Password authentication is disabled, declined or requires another factor.
    PasswordRefused,
    /// Anything else that went wrong in the protocol.
    Protocol(String),
}

impl std::fmt::Display for SshError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SshError::Unresolved(detail) | SshError::Unreachable(detail) => f.write_str(detail),
            SshError::Timeout(step) => write!(f, "timed out while {step}"),
            SshError::HostKeyChanged { .. } => f.write_str(
                "the machine's host key is not the pinned one: connection refused until it is \
                 pinned again",
            ),
            SshError::KeyRefused => f.write_str("the machine refused lan-c0d3r' key"),
            SshError::PasswordRefused => f.write_str("SSH password authentication was refused or is unavailable. Use manual setup if required."),
            SshError::Protocol(detail) => write!(f, "SSH: {detail}"),
        }
    }
}

impl std::error::Error for SshError {}

impl From<russh::Error> for SshError {
    fn from(error: russh::Error) -> Self {
        SshError::Protocol(error.to_string())
    }
}

/// Checks the host key against the pinned one, and keeps the key it saw.
struct Verifier {
    pinned: Option<PublicKey>,
    seen: Arc<Mutex<Option<PublicKey>>>,
}

impl client::Handler for Verifier {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        offered: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        // Host certificates are not supported: only a pinned plain key.
        let PublicKeyOrCertificate::PublicKey { key, .. } = offered else {
            return Ok(false);
        };
        *self
            .seen
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(key.clone());
        Ok(self
            .pinned
            .as_ref()
            .is_some_and(|pinned| pinned.key_data() == key.key_data()))
    }
}

fn config() -> Arc<client::Config> {
    Arc::new(client::Config {
        client_id: SshId::Standard(format!("SSH-2.0-lan-c0d3r_{}", crate::VERSION).into()),
        inactivity_timeout: Some(Duration::from_secs(120)),
        keepalive_interval: Some(Duration::from_secs(15)),
        keepalive_max: 3,
        nodelay: true,
        ..Default::default()
    })
}

async fn open(host: &str, port: u16) -> Result<TcpStream, SshError> {
    let address = net::resolve(host, port)
        .await
        .map_err(SshError::Unresolved)?;
    match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(address)).await {
        Err(_) => Err(SshError::Unreachable(format!("no answer from {address}"))),
        Ok(Err(error)) => Err(SshError::Unreachable(format!("{address}: {error}"))),
        Ok(Ok(stream)) => Ok(stream),
    }
}

/// The host key the machine showed, once the key exchange got that far.
type Seen = Arc<Mutex<Option<PublicKey>>>;

fn take(seen: &Seen) -> Option<PublicKey> {
    seen.lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// Starts the key exchange, accepting only `pinned` (or no key at all).
/// Also gives the gateway's own address on the connection: the one the
/// machine's `from=` sees.
async fn handshake(
    host: &str,
    port: u16,
    pinned: Option<&PublicKey>,
) -> (Result<(Handle<Verifier>, IpAddr), SshError>, Seen) {
    let seen: Seen = Arc::new(Mutex::new(None));
    let verifier = Verifier {
        pinned: pinned.cloned(),
        seen: Arc::clone(&seen),
    };
    let result = async {
        let stream = open(host, port).await?;
        let local = stream
            .local_addr()
            .map_err(|error| SshError::Unreachable(error.to_string()))?
            .ip();
        match tokio::time::timeout(
            CONNECT_TIMEOUT,
            client::connect_stream(config(), stream, verifier),
        )
        .await
        {
            Err(_) => Err(SshError::Timeout("exchanging keys")),
            Ok(result) => result.map(|handle| (handle, local)).map_err(SshError::from),
        }
    }
    .await;
    (result, seen)
}

/// Turns a failure into `HostKeyChanged` when the machine showed another
/// key: whichever step noticed, that is the reason.
fn explain(error: SshError, seen: &Seen, pinned: &PublicKey) -> SshError {
    match take(seen) {
        Some(offered) if offered.key_data() != pinned.key_data() => SshError::HostKeyChanged {
            offered: Box::new(offered),
        },
        _ => error,
    }
}

/// Fetches the host key a machine shows, without authenticating.
pub async fn scan_host_key(host: &str, port: u16) -> Result<PublicKey, SshError> {
    let (result, seen) = handshake(host, port, None).await;
    let error = match result {
        Ok((mut handle, _)) => {
            // The handle may come back before the key check runs: wait for
            // the session to end, which it does once the key is refused.
            let _ =
                tokio::time::timeout(CONNECT_TIMEOUT, handle.authenticate_none("lan-c0d3r")).await;
            None
        }
        Err(error) => Some(error),
    };
    match (take(&seen), error) {
        (Some(key), _) => Ok(key),
        (None, Some(error)) => Err(error),
        (None, None) => Err(SshError::Protocol("the machine showed no host key".into())),
    }
}

/// An authenticated connection to a machine.
pub struct Session {
    handle: Handle<Verifier>,
    pub host_key: PublicKey,
    /// The gateway's address on this connection.
    pub local_address: IpAddr,
}

/// Which output stream a remote command wrote to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stream {
    Stdout,
    Stderr,
}

/// What a remote command did.
#[derive(Debug, Default)]
pub struct Output {
    /// `None` if the command ended without an exit status (a signal, or the
    /// connection dropped).
    pub status: Option<u32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub truncated: bool,
}

impl Output {
    pub fn success(&self) -> bool {
        self.status == Some(0)
    }

    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    /// The first lines of standard error, made printable, for messages.
    pub fn stderr_summary(&self) -> String {
        let text = String::from_utf8_lossy(&self.stderr);
        let summary: String = text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .take(3)
            .collect::<Vec<_>>()
            .join("; ")
            .chars()
            .map(|c| if c.is_control() { '?' } else { c })
            .take(300)
            .collect();
        summary
    }
}

/// Connects to `user@host:port`, refusing any host key but `pinned`, and
/// authenticates with `key`.
pub async fn connect(
    host: &str,
    port: u16,
    user: &str,
    pinned: &PublicKey,
    key: &PrivateKey,
) -> Result<Session, SshError> {
    let (result, seen) = handshake(host, port, Some(pinned)).await;
    let (mut handle, local_address) = result.map_err(|error| explain(error, &seen, pinned))?;
    let auth = tokio::time::timeout(
        CONNECT_TIMEOUT,
        handle.authenticate_publickey(
            user,
            PrivateKeyWithHashAlg::new(Arc::new(key.clone()), None),
        ),
    )
    .await
    .map_err(|_| explain(SshError::Timeout("authenticating"), &seen, pinned))?
    .map_err(|error| explain(error.into(), &seen, pinned))?;
    if !auth.success() {
        let _ = handle.disconnect(Disconnect::ByApplication, "", "en").await;
        return Err(SshError::KeyRefused);
    }
    Ok(Session {
        handle,
        host_key: pinned.clone(),
        local_address,
    })
}

/// Only used for interactive enrollment. Move the password directly into
/// the SSH library, never a command, response, log or database.
pub(crate) async fn connect_password(
    host: &str,
    port: u16,
    user: &str,
    pinned: &PublicKey,
    password: String,
) -> Result<Session, SshError> {
    let (result, seen) = handshake(host, port, Some(pinned)).await;
    let (mut handle, local_address) = result.map_err(|error| explain(error, &seen, pinned))?;
    // Require evidence of the exact host-key exchange before sending a secret.
    if !take(&seen).is_some_and(|key| key.key_data() == pinned.key_data()) {
        return Err(SshError::Protocol("host key was not verified".into()));
    }
    let auth = tokio::time::timeout(
        CONNECT_TIMEOUT,
        handle.authenticate_password(user, password),
    )
    .await
    .map_err(|_| SshError::Timeout("authenticating"))?
    // Suppress protocol details from the password-authenticated exchange.
    .map_err(|_| SshError::PasswordRefused)?;
    if !auth.success() {
        let _ = handle.disconnect(Disconnect::ByApplication, "", "en").await;
        return Err(SshError::PasswordRefused);
    }
    Ok(Session {
        handle,
        host_key: pinned.clone(),
        local_address,
    })
}

impl Session {
    pub async fn sftp(&self, saving: bool) -> Result<russh_sftp::client::RawSftpSession, SshError> {
        let channel = self.handle.channel_open_session().await?;
        channel.request_subsystem(true, "sftp").await?;
        let client = russh_sftp::client::RawSftpSession::new(channel.into_stream());
        let version = client
            .init()
            .await
            .map_err(|_| SshError::Protocol("SFTP is unavailable on this machine".into()))?;
        if saving
            && version
                .extensions
                .get("posix-rename@openssh.com")
                .map(String::as_str)
                != Some("1")
        {
            return Err(SshError::Protocol(
                "This SFTP server does not support atomic saves.".into(),
            ));
        }
        Ok(client)
    }

    /// Runs `command`, feeding it `stdin` if given, for at most `timeout`.
    pub async fn exec(
        &self,
        command: &RemoteCommand,
        stdin: Option<&[u8]>,
        timeout: Duration,
    ) -> Result<Output, SshError> {
        self.exec_streaming(command, stdin, timeout, |_, _| {})
            .await
    }

    /// Runs `command`, passing each chunk of stdout or stderr to `on_data` as
    /// it arrives, and returning the bounded `Output`.
    pub async fn exec_streaming<F>(
        &self,
        command: &RemoteCommand,
        stdin: Option<&[u8]>,
        timeout: Duration,
        on_data: F,
    ) -> Result<Output, SshError>
    where
        F: FnMut(Stream, &[u8]),
    {
        tokio::time::timeout(timeout, self.exec_inner(command, stdin, on_data))
            .await
            .map_err(|_| SshError::Timeout("running a command"))?
    }

    async fn exec_inner<F>(
        &self,
        command: &RemoteCommand,
        stdin: Option<&[u8]>,
        mut on_data: F,
    ) -> Result<Output, SshError>
    where
        F: FnMut(Stream, &[u8]),
    {
        let mut channel = self.handle.channel_open_session().await?;
        channel.exec(true, command.as_str()).await?;
        if let Some(stdin) = stdin {
            channel.data(stdin).await?;
        }
        channel.eof().await?;

        let mut output = Output::default();
        let keep = |buffer: &mut Vec<u8>, data: &[u8], truncated: &mut bool| {
            let room = MAX_OUTPUT.saturating_sub(buffer.len());
            if data.len() > room {
                *truncated = true;
            }
            buffer.extend_from_slice(&data[..data.len().min(room)]);
        };
        while let Some(message) = channel.wait().await {
            match message {
                ChannelMsg::Data { data } => {
                    on_data(Stream::Stdout, &data);
                    keep(&mut output.stdout, &data, &mut output.truncated);
                }
                ChannelMsg::ExtendedData { data, ext: 1 } => {
                    on_data(Stream::Stderr, &data);
                    keep(&mut output.stderr, &data, &mut output.truncated);
                }
                ChannelMsg::ExitStatus { exit_status } => output.status = Some(exit_status),
                ChannelMsg::Close => break,
                _ => {}
            }
        }
        Ok(output)
    }

    /// Send a batch of JSON lines and keep stdin open until the requested
    /// response arrives. Ignore notifications and never echo protocol logs.
    pub async fn json_reply(
        &self,
        command: &RemoteCommand,
        input: &[u8],
        id: u64,
    ) -> Result<serde_json::Value, SshError> {
        tokio::time::timeout(Duration::from_secs(20), async {
            let mut channel = self.handle.channel_open_session().await?;
            channel.exec(true, command.as_str()).await?;
            channel.data(input).await?;
            let mut line = Vec::new();
            let mut remaining = MAX_OUTPUT;
            while let Some(message) = channel.wait().await {
                match message {
                    ChannelMsg::Data { data } => {
                        remaining = remaining
                            .checked_sub(data.len())
                            .ok_or_else(|| SshError::Protocol("JSON response too large".into()))?;
                        for &byte in data.iter() {
                            if byte != b'\n' {
                                line.push(byte);
                                continue;
                            }
                            let reply = serde_json::from_slice::<serde_json::Value>(&line);
                            line.clear();
                            if let Ok(value) = reply
                                && value["id"].as_u64() == Some(id)
                                && (value.get("result").is_some() || value.get("error").is_some())
                            {
                                channel.eof().await?;
                                return Ok(value);
                            }
                        }
                    }
                    ChannelMsg::Close | ChannelMsg::Eof => break,
                    _ => {}
                }
            }
            Err(SshError::Protocol("No JSON response".into()))
        })
        .await
        .map_err(|_| SshError::Timeout("reading JSON response"))?
    }

    /// Runs `command` or the SSH login shell on a terminal of `cols` × `rows`, for a person to use.
    /// Returns once the machine has accepted both the terminal and the
    /// command.
    pub async fn open_terminal(
        &self,
        command: Option<&RemoteCommand>,
        cols: u32,
        rows: u32,
    ) -> Result<Terminal, SshError> {
        tokio::time::timeout(
            TERMINAL_TIMEOUT,
            self.open_terminal_inner(command, cols, rows, true),
        )
        .await
        .map_err(|_| SshError::Timeout("opening a terminal"))?
    }

    pub async fn open_pipe(&self, command: &RemoteCommand) -> Result<Terminal, SshError> {
        tokio::time::timeout(
            TERMINAL_TIMEOUT,
            self.open_terminal_inner(Some(command), 0, 0, false),
        )
        .await
        .map_err(|_| SshError::Timeout("opening a session pipe"))?
    }

    async fn open_terminal_inner(
        &self,
        command: Option<&RemoteCommand>,
        cols: u32,
        rows: u32,
        pty: bool,
    ) -> Result<Terminal, SshError> {
        let channel = self.handle.channel_open_session().await?;
        // Backspace sends DEL, as xterm.js does; line editing is UTF-8.
        let modes = [(Pty::VERASE, 0x7f), (Pty::IUTF8, 1)];
        if pty {
            channel
                .request_pty(true, TERM, cols, rows, 0, 0, &modes)
                .await?;
        }
        if let Some(command) = command {
            channel.exec(true, command.as_str()).await?;
        } else {
            channel.request_shell(true).await?;
        }
        let (mut reader, writer) = channel.split();
        let mut early = Vec::new();
        // The machine answers the two requests in order.
        for request in [
            "a terminal (is `pty` in its authorized_keys line?)",
            "the command",
        ]
        .into_iter()
        .skip(usize::from(!pty))
        {
            loop {
                match reader.wait().await {
                    Some(ChannelMsg::Success) => break,
                    Some(ChannelMsg::Failure) => {
                        return Err(SshError::Protocol(format!("the machine refused {request}")));
                    }
                    Some(message @ ChannelMsg::Data { .. }) => early.push(message),
                    Some(ChannelMsg::Eof | ChannelMsg::Close) | None => {
                        return Err(SshError::Protocol(
                            "the machine closed the terminal at once".into(),
                        ));
                    }
                    Some(_) => {}
                }
            }
        }
        Ok(Terminal {
            reader,
            writer,
            early,
        })
    }

    /// Opens an SSH `direct-tcpip` channel to `host:port` on the remote machine
    /// (used for `127.0.0.1:5900` VNC forwarding).
    pub async fn open_direct_tcpip(&self, host: &str, port: u32) -> Result<TcpChannel, SshError> {
        let origin = self.local_address.to_string();
        let channel = tokio::time::timeout(
            CONNECT_TIMEOUT,
            self.handle.channel_open_direct_tcpip(host, port, origin, 0),
        )
        .await
        .map_err(|_| SshError::Timeout("opening the remote screen channel"))??;
        let (reader, writer) = channel.split();
        Ok(TcpChannel { reader, writer })
    }

    /// Runs a fixed script: `/bin/sh -s -- ARGS…`, the script on stdin.
    pub async fn run_script(&self, script: &Script, timeout: Duration) -> Result<Output, SshError> {
        self.exec(&script.command, Some(script.body.as_bytes()), timeout)
            .await
    }

    pub async fn close(self) {
        let _ = self
            .handle
            .disconnect(Disconnect::ByApplication, "", "en")
            .await;
    }
}

/// A command running on a terminal on the machine.
pub struct Terminal {
    /// Output, the exit status, and the end of the channel.
    pub reader: ChannelReadHalf,
    /// Input and window changes.
    pub writer: ChannelWriteHalf<client::Msg>,
    /// Output that came before the machine accepted the command, to be
    /// handled before what `reader` gives.
    pub early: Vec<ChannelMsg>,
}

/// A forwarded TCP connection (`direct-tcpip`) inside an SSH session.
pub struct TcpChannel {
    pub reader: ChannelReadHalf,
    pub writer: ChannelWriteHalf<client::Msg>,
}

/// The address the machine sees the gateway connect from.
pub async fn gateway_address_for(host: &str, port: u16) -> Result<IpAddr, String> {
    let address: SocketAddr = net::resolve(host, port).await?;
    net::source_address(address.ip())
        .map_err(|error| format!("no route to {}: {error}", address.ip()))
}
