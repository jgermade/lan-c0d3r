//! The tunnel: lan-c0d3r reachable from anywhere through an intergate (or
//! another sish-compatible) server, set up from the web UI.
//!
//! The gateway connects to the server over SSH with the tunnel's own key
//! pair, refusing any host key but the pinned one, and asks it to forward
//! `<subdomain>:80` (STACK.md, security invariants 1 and 10). The server then
//! opens one `forwarded-tcpip` channel per visitor connection, and each
//! channel is served as an HTTP connection by a router of its own: no local
//! socket, so a request that came through the tunnel cannot pass for one
//! from the LAN, and the other way round.
//!
//! A supervisor task keeps the connection up, retrying with backoff, and
//! publishes its state for the UI. Unless codes sign in through the tunnel, a
//! checker requests the tunnel's public address without cookies, at each
//! connection and periodically, and warns when the request reaches
//! lan-c0d3r (invariant 6).

pub mod https;
pub mod passkeys;
pub mod settings;
pub mod visitors;
mod wire;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::connect_info::Connected;
use axum::serve::IncomingStream;
use russh::client::{self, Handle, Msg};
use russh::keys::{PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh::{Channel, ChannelOpenFailure, ChannelStream, Disconnect, SshId};
use serde::Serialize;
use tokio::net::TcpStream;
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::auth::{Auth, TunnelAccess};
use crate::db::{Db, DbError, unix_now};
use crate::keys::{fingerprint, random_hex};
use crate::net;

use visitors::{SignedIn, Visit, Visitors};
use wire::{Backlog, Wire};

pub use https::{DiscoverError, GateInfo, Https};
pub use settings::{Invalid, KeyRole, Kind, Settings, TunnelKey};

/// TCP connection, key exchange, authentication and the forward, each.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const FIRST_RETRY: Duration = Duration::from_secs(1);
const MAX_RETRY: Duration = Duration::from_secs(30);
/// A connection that lasted this long starts the backoff over.
const STABLE: Duration = Duration::from_secs(60);
/// How often the self-check runs unless codes sign in through the tunnel.
pub const CHECK_EVERY: Duration = Duration::from_secs(15 * 60);
/// Visitor connections waiting to be served; more are refused.
const MAX_WAITING: usize = 64;
/// The forward is an HTTP tunnel: intergate and sish read port 80 so.
pub const HTTP_PORT: u32 = 80;

/// Where the connection stands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum State {
    /// No tunnel is set up.
    Off,
    Connecting,
    Connected,
    /// The server refused the key: it has not been added to the subdomain
    /// yet (or was removed).
    KeyRefused,
    /// The server accepted the key but not the subdomain.
    ForwardRefused,
    /// The server showed another host key: no retries until the tunnel is
    /// set up again.
    HostKeyChanged {
        offered: String,
    },
    Unreachable {
        error: String,
    },
    Failed {
        error: String,
    },
}

#[derive(Clone, Debug, Serialize)]
pub struct Status {
    #[serde(flatten)]
    pub state: State,
    pub since: i64,
    /// When the next attempt is due, while it waits.
    pub retry_at: Option<i64>,
}

/// What the last self-check found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum CheckResult {
    /// Not checked: TOTP is on for the tunnel, or it is not connected.
    NotChecked,
    /// A request without cookies did not reach lan-c0d3r: the tunnel
    /// server answered it (with `status`) itself.
    NotReached { status: u16 },
    /// It reached lan-c0d3r: anyone with the address gets in.
    Exposed,
    /// The request failed, so nothing is known.
    Failed { error: String },
}

#[derive(Clone, Debug, Serialize)]
pub struct Check {
    #[serde(flatten)]
    pub result: CheckResult,
    pub at: Option<i64>,
}

/// Why a new key pair could not take over.
#[derive(Debug, PartialEq, Eq)]
pub enum RotateError {
    NoNextKey,
    NotSetUp,
    /// The server refused it, or the connection failed: the old key is back
    /// in use.
    Refused(State),
    Db(String),
}

impl std::fmt::Display for RotateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RotateError::NoNextKey => f.write_str("there is no new key to try"),
            RotateError::NotSetUp => f.write_str("no tunnel is set up"),
            RotateError::Refused(State::KeyRefused) => {
                f.write_str("the server refused the new key: add it to the subdomain first")
            }
            RotateError::Refused(state) => write!(f, "the new key did not connect: {state:?}"),
            RotateError::Db(error) => f.write_str(error),
        }
    }
}

/// Builds the router that serves the tunnel, for its public host name.
pub type RouterFor = Arc<dyn Fn(&str) -> Router + Send + Sync>;

/// The tunnel, as the server and the API see it. Cheap to clone.
#[derive(Clone)]
pub struct Tunnel {
    inner: Arc<Inner>,
}

struct Inner {
    db: Db,
    auth: Auth,
    https: Https,
    status: watch::Sender<Status>,
    check: watch::Sender<Check>,
    /// Self-check requests on their way: nonce → whether one arrived.
    probes: Mutex<HashMap<String, bool>>,
    running: tokio::sync::Mutex<Option<Running>>,
    /// Which supervisor may publish its state: the latest one.
    generation: Mutex<u64>,
    router: OnceLock<RouterFor>,
    check_now: Notify,
}

/// A tunnel being kept up. Dropping it stops it: the supervisor sees its
/// control channel close and disconnects.
struct Running {
    settings: Settings,
    control: mpsc::Sender<Control>,
    server: JoinHandle<()>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.server.abort();
    }
}

enum Control {
    /// Try now instead of waiting (the user just added the key).
    Retry,
    /// Reconnect with the next key; on success it becomes the one in use.
    TryNext(oneshot::Sender<Result<(), RotateError>>),
}

/// One visitor connection, from a `forwarded-tcpip` channel.
pub struct Incoming {
    stream: ChannelStream<Msg>,
    origin: String,
    backlog: Backlog,
}

/// Serves the channels the supervisor receives, as axum serves sockets.
pub struct TunnelListener {
    incoming: mpsc::Receiver<Incoming>,
    visitors: Visitors,
}

/// The visitor's address, as the tunnel server reported it: informative
/// only, never trusted. And whether they are signed in.
#[derive(Clone, Debug)]
pub struct Origin(pub String, SignedIn);

impl Connected<IncomingStream<'_, TunnelListener>> for SignedIn {
    fn connect_info(stream: IncomingStream<'_, TunnelListener>) -> Self {
        stream.remote_addr().1.clone()
    }
}

impl axum::serve::Listener for TunnelListener {
    type Io = Visit<ChannelStream<Msg>>;
    type Addr = Origin;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        while let Some(incoming) = self.incoming.recv().await {
            if let Some(visit) = self.visitors.admit(incoming.stream, incoming.backlog) {
                let origin = Origin(incoming.origin, visit.signed_in.clone());
                return (visit, origin);
            }
        }
        std::future::pending().await
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        Ok(Origin("tunnel".into(), SignedIn::default()))
    }
}

impl Tunnel {
    pub fn new(db: Db, auth: Auth, https: Https) -> Self {
        Tunnel {
            inner: Arc::new(Inner {
                db,
                auth,
                https,
                status: watch::Sender::new(Status {
                    state: State::Off,
                    since: unix_now(),
                    retry_at: None,
                }),
                check: watch::Sender::new(Check {
                    result: CheckResult::NotChecked,
                    at: None,
                }),
                probes: Mutex::new(HashMap::new()),
                running: tokio::sync::Mutex::new(None),
                generation: Mutex::new(0),
                router: OnceLock::new(),
                check_now: Notify::new(),
            }),
        }
    }

    /// Starts serving: the tunnel as set up, and the self-check. `router`
    /// builds what the tunnel serves (`web::router` with the tunnel's
    /// policy); it comes after the application state, which holds `self`.
    pub async fn start(&self, router: RouterFor) -> Result<(), DbError> {
        if self.inner.router.set(router).is_ok() {
            tokio::spawn(checker(Arc::clone(&self.inner)));
        }
        self.apply().await
    }

    /// Brings the running tunnel in line with the stored settings: stops
    /// it, and starts it again if it is set up.
    pub async fn apply(&self) -> Result<(), DbError> {
        let settings = self.inner.db.tunnel_settings().await?;
        let mut running = self.inner.running.lock().await;
        let generation = {
            let mut generation = lock(&self.inner.generation);
            *generation += 1;
            *generation
        };
        // The old supervisor, if any, disconnects as its control channel closes.
        *running = None;
        let Some(router) = self.inner.router.get() else {
            return Ok(());
        };
        let Some(settings) = settings else {
            self.inner.publish(generation, State::Off, None);
            return Ok(());
        };
        let (channels, incoming) = mpsc::channel(MAX_WAITING);
        let app = router(&settings.public_host());
        let app = app.into_make_service_with_connect_info::<SignedIn>();
        let listener = TunnelListener {
            incoming,
            visitors: Visitors::default(),
        };
        let server = tokio::spawn(async move {
            if let Err(error) = axum::serve(listener, app).await {
                tracing::error!(%error, "tunnel: serving stopped");
            }
        });
        let (control, commands) = mpsc::channel(4);
        self.inner.publish(generation, State::Connecting, None);
        tokio::spawn(supervise(
            Arc::clone(&self.inner),
            generation,
            settings.clone(),
            channels,
            commands,
        ));
        tracing::info!(
            server = settings.server(),
            url = settings.url(),
            "tunnel: starting"
        );
        *running = Some(Running {
            settings,
            control,
            server,
        });
        Ok(())
    }

    pub fn status(&self) -> Status {
        self.inner.status.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<Status> {
        self.inner.status.subscribe()
    }

    pub fn check(&self) -> Check {
        self.inner.check.borrow().clone()
    }

    /// The settings the tunnel runs with, if it runs.
    pub async fn settings(&self) -> Option<Settings> {
        self.inner
            .running
            .lock()
            .await
            .as_ref()
            .map(|running| running.settings.clone())
    }

    /// Skips the wait before the next attempt.
    pub async fn retry(&self) {
        if let Some(running) = self.inner.running.lock().await.as_ref() {
            let _ = running.control.try_send(Control::Retry);
        }
    }

    /// Reconnects with the next key pair. If the server accepts it, it
    /// becomes the one in use and the old one can be removed from the
    /// server; if not, the old one is used again (invariant 10).
    pub async fn try_next_key(&self) -> Result<(), RotateError> {
        match self.inner.db.tunnel_key(KeyRole::Next).await {
            Ok(Some(_)) => {}
            Ok(None) => return Err(RotateError::NoNextKey),
            Err(error) => return Err(RotateError::Db(error.to_string())),
        }
        let (reply, answer) = oneshot::channel();
        {
            let running = self.inner.running.lock().await;
            let Some(running) = running.as_ref() else {
                return Err(RotateError::NotSetUp);
            };
            if running.control.send(Control::TryNext(reply)).await.is_err() {
                return Err(RotateError::NotSetUp);
            }
        }
        answer.await.unwrap_or(Err(RotateError::NotSetUp))
    }

    /// Runs the self-check soon (TOTP was just turned off, or the user asked).
    pub fn check_soon(&self) {
        self.inner.check_now.notify_one();
    }

    /// Runs the self-check now, whatever the TOTP setting, and gives its result.
    pub async fn check_now(&self) -> Check {
        self.inner.run_check().await;
        self.check()
    }

    /// Whether `nonce` names a self-check request on its way: the tunnel's
    /// router calls this when one arrives.
    pub fn probe_arrived(&self, nonce: &str) -> bool {
        match lock(&self.inner.probes).get_mut(nonce) {
            Some(seen) => {
                *seen = true;
                true
            }
            None => false,
        }
    }

    pub fn https(&self) -> &Https {
        &self.inner.https
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Inner {
    /// Publishes a state, if `generation` is still the latest supervisor.
    fn publish(&self, generation: u64, state: State, retry_at: Option<i64>) {
        if *lock(&self.generation) != generation {
            return;
        }
        self.status.send_if_modified(|status| {
            if status.state == state && status.retry_at == retry_at {
                return false;
            }
            if status.state != state {
                status.since = unix_now();
            }
            status.state = state;
            status.retry_at = retry_at;
            true
        });
    }

    async fn run_check(&self) {
        let Some(settings) = self.settings().await else {
            return;
        };
        // Strangers must not reach lan-c0d3r at all, or, where passkeys keep
        // them out, nothing behind the sign-in.
        let path = match self.auth.tunnel_access(&settings.url()).await {
            Ok(TunnelAccess::Off) => "probe",
            Ok(TunnelAccess::Passkey) => "guarded-probe",
            Ok(TunnelAccess::Totp) | Err(_) => return self.clear_check(),
        };
        let nonce = random_hex(16);
        lock(&self.probes).insert(nonce.clone(), false);
        let url = format!("{}/api/tunnel/{path}/{nonce}", settings.url());
        let answer = self.https.probe(&url).await;
        let arrived = lock(&self.probes).remove(&nonce).unwrap_or(false);
        let result = match (arrived, answer) {
            (true, _) => CheckResult::Exposed,
            (false, Ok(status)) => CheckResult::NotReached { status },
            (false, Err(error)) => CheckResult::Failed { error },
        };
        match &result {
            CheckResult::Exposed => tracing::warn!(
                url = settings.url(),
                "tunnel self-check: a request without a sign-in got in through the tunnel: \
                 anyone with the address does"
            ),
            CheckResult::NotReached { status } => {
                tracing::info!(
                    status,
                    "tunnel self-check: a request without a sign-in did not get in"
                )
            }
            CheckResult::Failed { error } => tracing::warn!(%error, "tunnel self-check failed"),
            CheckResult::NotChecked => {}
        }
        self.check.send_replace(Check {
            result,
            at: Some(unix_now()),
        });
    }

    async fn settings(&self) -> Option<Settings> {
        let running = self.running.lock().await;
        running.as_ref().map(|running| running.settings.clone())
    }

    fn clear_check(&self) {
        self.check.send_if_modified(|check| {
            if check.result == CheckResult::NotChecked {
                return false;
            }
            *check = Check {
                result: CheckResult::NotChecked,
                at: None,
            };
            true
        });
    }
}

/// Runs the self-check while the tunnel is connected, unless codes sign in: at each connection, every `CHECK_EVERY`, and when asked.
async fn checker(inner: Arc<Inner>) {
    let mut status = inner.status.subscribe();
    loop {
        let connected = status.borrow_and_update().state == State::Connected;
        if connected {
            inner.run_check().await;
        } else {
            inner.clear_check();
        }
        tokio::select! {
            _ = tokio::time::sleep(CHECK_EVERY) => {}
            _ = inner.check_now.notified() => {}
            changed = status.changed() => if changed.is_err() { return },
        }
    }
}

/// Keeps the tunnel connected until its control channel closes.
async fn supervise(
    inner: Arc<Inner>,
    generation: u64,
    settings: Settings,
    channels: mpsc::Sender<Incoming>,
    mut control: mpsc::Receiver<Control>,
) {
    let publish = |state: State, retry_at: Option<i64>| inner.publish(generation, state, retry_at);
    let mut delay = FIRST_RETRY;
    // A rotation in progress: the next key, and who waits for the answer.
    let mut trying: Option<(TunnelKey, oneshot::Sender<Result<(), RotateError>>)> = None;
    loop {
        let key = match &trying {
            Some((key, _)) => key.clone(),
            None => match inner.db.ensure_tunnel_key().await {
                Ok(key) => key,
                Err(error) => {
                    tracing::error!(%error, "tunnel: no key pair");
                    publish(
                        State::Failed {
                            error: error.to_string(),
                        },
                        None,
                    );
                    return;
                }
            },
        };
        publish(State::Connecting, None);
        let attempt = tokio::select! {
            attempt = connect(&settings, &key, channels.clone()) => attempt,
            command = control.recv() => match command {
                None => return,
                Some(Control::Retry) => continue,
                Some(Control::TryNext(reply)) => {
                    trying = next_key(&inner, reply).await;
                    continue;
                }
            },
        };
        let failure = match attempt {
            Ok(mut live) => {
                match trying.take() {
                    Some((_, reply)) => {
                        let promoted = inner.db.promote_next_tunnel_key().await;
                        tracing::info!("tunnel: the new key works and is now in use");
                        let _ = reply
                            .send(promoted.map_err(|error| RotateError::Db(error.to_string())));
                    }
                    None => {
                        if let Err(error) = inner.db.mark_tunnel_key_verified().await {
                            tracing::warn!(%error, "tunnel: recording the key as accepted");
                        }
                    }
                }
                tracing::info!(url = settings.url(), "tunnel: connected");
                publish(State::Connected, None);
                let started = Instant::now();
                let switching = loop {
                    tokio::select! {
                        _ = live.closed() => break false,
                        command = control.recv() => match command {
                            None => {
                                live.disconnect().await;
                                return;
                            }
                            Some(Control::Retry) => {}
                            Some(Control::TryNext(reply)) => {
                                trying = next_key(&inner, reply).await;
                                if trying.is_some() {
                                    live.disconnect().await;
                                    break true;
                                }
                            }
                        },
                    }
                };
                if switching || started.elapsed() >= STABLE {
                    delay = FIRST_RETRY;
                }
                if switching {
                    continue;
                }
                tracing::warn!("tunnel: the connection dropped");
                State::Unreachable {
                    error: format!("the connection to {} dropped", settings.server()),
                }
            }
            Err(error) => {
                let state = error.state();
                if let Some((_, reply)) = trying.take() {
                    // Back to the key in use, at once.
                    tracing::warn!(?state, "tunnel: the new key did not connect");
                    let _ = reply.send(Err(RotateError::Refused(state)));
                    continue;
                }
                tracing::warn!(?state, "tunnel: not connected");
                state
            }
        };
        if let State::HostKeyChanged { .. } = failure {
            // Only setting the tunnel up again (a new host key) helps.
            publish(failure, None);
            loop {
                match control.recv().await {
                    None => return,
                    Some(Control::Retry) => break,
                    Some(Control::TryNext(reply)) => {
                        let _ = reply.send(Err(RotateError::Refused(State::HostKeyChanged {
                            offered: String::new(),
                        })));
                    }
                }
            }
            continue;
        }
        publish(failure, Some(unix_now() + delay.as_secs() as i64));
        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            command = control.recv() => match command {
                None => return,
                Some(Control::Retry) => {}
                Some(Control::TryNext(reply)) => trying = next_key(&inner, reply).await,
            },
        }
        delay = (delay * 2).min(MAX_RETRY);
    }
}

/// Loads the next key for a rotation, or answers that there is none.
async fn next_key(
    inner: &Inner,
    reply: oneshot::Sender<Result<(), RotateError>>,
) -> Option<(TunnelKey, oneshot::Sender<Result<(), RotateError>>)> {
    match inner.db.tunnel_key(KeyRole::Next).await {
        Ok(Some(key)) => Some((key, reply)),
        Ok(None) => {
            let _ = reply.send(Err(RotateError::NoNextKey));
            None
        }
        Err(error) => {
            let _ = reply.send(Err(RotateError::Db(error.to_string())));
            None
        }
    }
}

#[derive(Debug)]
enum ConnectError {
    Unreachable(String),
    HostKeyChanged(String),
    KeyRefused,
    ForwardRefused,
    Failed(String),
}

impl ConnectError {
    fn state(self) -> State {
        match self {
            ConnectError::Unreachable(error) => State::Unreachable { error },
            ConnectError::HostKeyChanged(offered) => State::HostKeyChanged { offered },
            ConnectError::KeyRefused => State::KeyRefused,
            ConnectError::ForwardRefused => State::ForwardRefused,
            ConnectError::Failed(error) => State::Failed { error },
        }
    }
}

/// An open tunnel connection.
struct Live {
    handle: Handle<TunnelHandler>,
    /// Resolves when the session ends (its handler is dropped).
    closed: oneshot::Receiver<()>,
}

impl Live {
    async fn closed(&mut self) {
        let _ = (&mut self.closed).await;
    }

    async fn disconnect(self) {
        let _ = self
            .handle
            .disconnect(Disconnect::ByApplication, "", "en")
            .await;
    }
}

type Seen = Arc<Mutex<Option<String>>>;

struct TunnelHandler {
    /// The pinned host key's fingerprint.
    pinned: String,
    /// The fingerprint the server showed.
    seen: Seen,
    subdomain: String,
    channels: mpsc::Sender<Incoming>,
    backlog: Backlog,
    /// Dropped with the handler, when the session ends.
    _closed: oneshot::Sender<()>,
}

impl client::Handler for TunnelHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        offered: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        // Host certificates are not supported: only the pinned plain key.
        let PublicKeyOrCertificate::PublicKey { key, .. } = offered else {
            return Ok(false);
        };
        let offered = fingerprint(key);
        let matches = offered == self.pinned;
        *lock(&self.seen) = Some(offered);
        Ok(matches)
    }

    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: Channel<Msg>,
        connected_address: &str,
        connected_port: u32,
        originator_address: &str,
        originator_port: u32,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        // Only the forward this connection asked for.
        if !connected_address.eq_ignore_ascii_case(&self.subdomain) || connected_port != HTTP_PORT {
            reply
                .reject(ChannelOpenFailure::AdministrativelyProhibited)
                .await;
            return Ok(());
        }
        let Ok(permit) = self.channels.try_reserve() else {
            tracing::warn!("tunnel: too many connections waiting, one refused");
            reply.reject(ChannelOpenFailure::ResourceShortage).await;
            return Ok(());
        };
        reply.accept().await;
        permit.send(Incoming {
            stream: channel.into_stream(),
            backlog: self.backlog.clone(),
            origin: settings::join_host_port(
                originator_address,
                u16::try_from(originator_port).unwrap_or(0),
            ),
        });
        Ok(())
    }
}

fn ssh_config() -> Arc<client::Config> {
    Arc::new(client::Config {
        client_id: SshId::Standard(format!("SSH-2.0-lan-c0d3r_{}", crate::VERSION).into()),
        // A tunnel is often idle: keepalives tell a dead connection.
        inactivity_timeout: None,
        keepalive_interval: Some(Duration::from_secs(15)),
        keepalive_max: 3,
        nodelay: true,
        ..Default::default()
    })
}

/// Connects, authenticates with `key` and asks for the forward.
async fn connect(
    settings: &Settings,
    key: &TunnelKey,
    channels: mpsc::Sender<Incoming>,
) -> Result<Live, ConnectError> {
    let server = settings.server();
    let address = net::resolve(&settings.server_host, settings.server_port)
        .await
        .map_err(ConnectError::Unreachable)?;
    let stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(address))
        .await
        .map_err(|_| ConnectError::Unreachable(format!("no answer from {server}")))?
        .map_err(|error| ConnectError::Unreachable(format!("{server}: {error}")))?;
    let seen: Seen = Arc::new(Mutex::new(None));
    let (closed, closed_rx) = oneshot::channel();
    let backlog = Backlog::default();
    let handler = TunnelHandler {
        pinned: settings.host_key.clone(),
        seen: Arc::clone(&seen),
        subdomain: settings.subdomain.clone(),
        channels,
        backlog: backlog.clone(),
        _closed: closed,
    };
    // Whichever step failed, another host key is the reason.
    let changed = || {
        lock(&seen)
            .clone()
            .filter(|offered| *offered != settings.host_key)
            .map(ConnectError::HostKeyChanged)
    };
    let mut handle = match tokio::time::timeout(
        CONNECT_TIMEOUT,
        client::connect_stream(ssh_config(), Wire::new(stream, backlog), handler),
    )
    .await
    {
        Err(_) => {
            return Err(changed().unwrap_or_else(|| {
                ConnectError::Unreachable(format!("{server}: timed out exchanging keys"))
            }));
        }
        Ok(Err(error)) => {
            return Err(changed().unwrap_or(ConnectError::Failed(error.to_string())));
        }
        Ok(Ok(handle)) => handle,
    };
    let auth = tokio::time::timeout(
        CONNECT_TIMEOUT,
        handle.authenticate_publickey(
            settings.subdomain.clone(),
            PrivateKeyWithHashAlg::new(Arc::new(key.private.clone()), None),
        ),
    )
    .await
    .map_err(|_| ConnectError::Unreachable(format!("{server}: timed out authenticating")))?
    .map_err(|error| changed().unwrap_or(ConnectError::Failed(error.to_string())))?;
    if !auth.success() {
        let _ = handle.disconnect(Disconnect::ByApplication, "", "en").await;
        return Err(ConnectError::KeyRefused);
    }
    match tokio::time::timeout(
        CONNECT_TIMEOUT,
        handle.tcpip_forward(settings.subdomain.clone(), HTTP_PORT),
    )
    .await
    {
        Err(_) => Err(ConnectError::Unreachable(format!(
            "{server}: timed out asking for the subdomain"
        ))),
        Ok(Err(russh::Error::RequestDenied)) => {
            let _ = handle.disconnect(Disconnect::ByApplication, "", "en").await;
            Err(ConnectError::ForwardRefused)
        }
        Ok(Err(error)) => Err(ConnectError::Failed(error.to_string())),
        Ok(Ok(_)) => Ok(Live {
            handle,
            closed: closed_rx,
        }),
    }
}
