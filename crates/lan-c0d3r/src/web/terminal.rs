//! A browser terminal for a local gateway shell, a legacy loopback SSH shell, or a tmux session:
//! `GET /api/machines/{id}/sessions/{name}/attach?cols=C&rows=R`, upgraded to
//! a WebSocket.
//!
//! Binary messages carry the terminal's bytes, both ways. Text messages are
//! JSON. The browser sends `{"type":"resize","cols":C,"rows":R}`, and, for a
//! tmux session, `{"type":"history",…}` (`tmux::HistoryQuery`) to read rows
//! while the person scrolls, one at a time; the answer is
//! `{"type":"history","id":N,…}` with the rows or an `error`. The server
//! sends `{"type":"ready"}` once attached, then, when the terminal ends,
//! either `{"type":"exit","ended":B,"status":S}` (`ended`: the session is
//! gone, not just detached) or `{"type":"error","error":"…","code":"…"}`.
//!
//! Each side waits for the other instead of buffering: input waits until
//! the machine takes it, output until the browser does. Closing the
//! WebSocket closes the SSH connection, which detaches the tmux client; the
//! session goes on. A local shell ends when its private broker socket closes.
//!
//! A terminal opened by a device closes when that device is revoked, at
//! once, or within a minute if another process removed it (`lan-c0d3r totp
//! reset`). It then sends `{"type":"error","code":"signed_out",...}`.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::rejection::{PathRejection, QueryRejection};
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade, close_code};
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use russh::{ChannelMsg, ChannelReadHalf, ChannelWriteHalf, client};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{
    UnixStream,
    unix::{OwnedReadHalf, OwnedWriteHalf},
};
use tokio::sync::{broadcast, mpsc};
use tokio::time::Instant;

use super::api::{ApiError, ApiResult, AppState};
use super::auth::Caller;
use super::sessions;
use crate::access::{Access, AccessError};
use crate::auth::{ACCESS_CHANGED, Auth, AuthError};
use crate::machines::Machine;
use crate::ssh::{Session, Terminal};
use crate::tmux::{self, HistoryQuery, TmuxError};

/// How many terminals may be open at once, over all machines.
pub const MAX_TERMINALS: usize = 16;
/// The largest message the browser may send: a big paste comes in pieces.
const MAX_MESSAGE: usize = 1 << 20;
const MAX_COLS: u32 = 1000;
const MAX_ROWS: u32 = 500;
const PING_EVERY: Duration = Duration::from_secs(30);
/// A browser that has said nothing for this long, not even a pong, is gone.
/// Also the longest a message to the browser may wait to be sent.
const SILENCE_LIMIT: Duration = Duration::from_secs(75);
/// Inputs waiting for the machine to take them.
const INPUT_QUEUE: usize = 16;
/// How often an open terminal checks that its device still exists.
const DEVICE_CHECK_EVERY: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Size {
    cols: u32,
    rows: u32,
}

fn valid_size(cols: u32, rows: u32) -> bool {
    (1..=MAX_COLS).contains(&cols) && (1..=MAX_ROWS).contains(&rows)
}

/// What the browser sends as text.
#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Control {
    Resize { cols: u32, rows: u32 },
    History(HistoryQuery),
}

fn parse_control(text: &str) -> Option<Control> {
    match serde_json::from_str(text).ok()? {
        Control::Resize { cols, rows } if valid_size(cols, rows) => {
            Some(Control::Resize { cols, rows })
        }
        Control::History(query) if query.is_valid() => Some(Control::History(query)),
        Control::Resize { .. } | Control::History(_) => None,
    }
}

enum Input {
    Data(Bytes),
    Resize { cols: u32, rows: u32 },
}

pub async fn attach(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    path: Result<Path<(i64, String)>, PathRejection>,
    size: Result<Query<Size>, QueryRejection>,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> ApiResult<Response> {
    let (machine, name) = sessions::named(&state, path).await?;
    start(state, caller, machine, Target::Session(name), size, upgrade).await
}

pub async fn host_shell(
    headers: axum::http::HeaderMap,
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    id: Result<Path<i64>, PathRejection>,
    size: Result<Query<Size>, QueryRejection>,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> ApiResult<Response> {
    let machine = state.machine(id).await?;
    if !matches!(machine.host.as_str(), "127.0.0.1" | "::1") {
        return Err(ApiError::NotFound);
    }
    start(state, caller, machine, Target::Host(headers), size, upgrade).await
}

/// Local gateway shell: no machine registration, SSH key or SSH server.
pub async fn local_host_shell(
    headers: axum::http::HeaderMap,
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    size: Result<Query<Size>, QueryRejection>,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> ApiResult<Response> {
    let Query(size) = size?;
    if !valid_size(size.cols, size.rows) {
        return Err(ApiError::BadRequest {
            status: StatusCode::BAD_REQUEST,
            message: format!("cols must be 1 to {MAX_COLS}, rows 1 to {MAX_ROWS}"),
        });
    }
    let upgrade = upgrade.map_err(|rejection| ApiError::BadRequest {
        status: rejection.status(),
        message: rejection.body_text(),
    })?;
    let permit = Arc::clone(&state.terminals)
        .try_acquire_owned()
        .map_err(|_| ApiError::Coded {
            status: StatusCode::SERVICE_UNAVAILABLE,
            code: "too_many_terminals",
            message: format!("{MAX_TERMINALS} terminals are open already: close one first"),
        })?;
    let watch = DeviceWatch::new(state.auth.clone(), &caller);
    Ok(upgrade
        .max_message_size(MAX_MESSAGE)
        .max_frame_size(MAX_MESSAGE)
        .on_upgrade(move |mut socket| async move {
            let _permit = permit;
            if let Err(error) = super::passkeys::authorize(&state, &headers, &mut socket).await {
                let (_, body) = error.parts();
                finish(&mut socket, with_type(body, "error"), close_code::POLICY).await;
                return;
            }
            if !matches!(watch.still_in().await, Ok(true)) {
                return;
            }
            run_local(socket, watch, size, state.host_terminal_socket).await;
        }))
}

async fn connect_local(size: Size, path: &std::path::Path) -> std::io::Result<UnixStream> {
    // A fixed root-managed socket, never a path or command from the browser.
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut stream = UnixStream::connect(path).await?;
        stream
            .write_all(&pipe_frame(Input::Resize {
                cols: size.cols,
                rows: size.rows,
            }))
            .await?;
        if stream.read_u8().await? != crate::host_terminal::READY {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        Ok(stream)
    })
    .await
    .map_err(std::io::Error::other)?
}

async fn run_local(
    mut socket: WebSocket,
    watch: DeviceWatch,
    size: Size,
    path: std::path::PathBuf,
) {
    // Revocation also cancels a connection whose broker is still starting.
    let mut watch = std::pin::pin!(signed_out(watch));
    let stream = tokio::select! {
        result = connect_local(size, &path) => match result {
            Ok(stream) => stream,
            Err(error) => {
                tracing::warn!(%error, "local host terminal unavailable");
                finish(&mut socket, json!({
                    "type": "error", "code": "host_terminal_unavailable",
                    "error": "Local terminal unavailable. Reinstall with setup.sh to provision its isolated service and try again."
                }), close_code::ERROR).await;
                return;
            }
        },
        () = &mut watch => {
            finish(&mut socket, json!({"type":"error","code":"signed_out","error":"this device was signed out"}), close_code::POLICY).await;
            return;
        }
    };
    let (reader, writer) = stream.into_split();
    let (end, _) = bridge_io(
        &mut socket,
        Reader::Local(reader),
        Writer::Local(writer),
        Vec::new(),
        &mut watch,
        None,
        None,
    )
    .await;
    match end {
        End::Browser(_) => {},
        End::BadMessage => finish(&mut socket, json!({"type":"error","code":"bad_message","error":"the browser sent a message the terminal does not understand"}), close_code::POLICY).await,
        End::SignedOut => finish(&mut socket, json!({"type":"error","code":"signed_out","error":"this device was signed out"}), close_code::POLICY).await,
        End::Machine => finish(&mut socket, json!({"type":"exit","ended":true,"status":null}), close_code::NORMAL).await,
    }
}

enum Backend {
    Host,
    Tmux(String),
    Windows(crate::remote::RemoteCommand, bool),
}

enum Target {
    Session(String),
    Host(axum::http::HeaderMap),
}

async fn start(
    state: AppState,
    caller: Caller,
    machine: Machine,
    target: Target,
    size: Result<Query<Size>, QueryRejection>,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> ApiResult<Response> {
    let Query(size) = size?;
    if !valid_size(size.cols, size.rows) {
        return Err(ApiError::BadRequest {
            status: StatusCode::BAD_REQUEST,
            message: format!("cols must be 1 to {MAX_COLS}, rows 1 to {MAX_ROWS}"),
        });
    }
    let upgrade = upgrade.map_err(|rejection| ApiError::BadRequest {
        status: rejection.status(),
        message: rejection.body_text(),
    })?;
    let (backend, name, headers) = match target {
        Target::Session(name) => {
            let backend = if let Some(detected) = state.db.capabilities(machine.id).await?
                && detected.capabilities.os == "windows"
            {
                if matches!(machine.host.as_str(), "127.0.0.1" | "::1") {
                    return Err(ApiError::NotFound);
                }
                let command = crate::windows::launcher(&detected.capabilities, &name)
                    .ok_or(ApiError::NotFound)?;
                Backend::Windows(command, name.ends_with("-saved"))
            } else {
                Backend::Tmux(state.access.tmux_path(&machine).await?)
            };
            (backend, name, None)
        }
        Target::Host(headers) => (Backend::Host, "host shell".to_owned(), Some(headers)),
    };
    let permit = Arc::clone(&state.terminals)
        .try_acquire_owned()
        .map_err(|_| ApiError::Coded {
            status: StatusCode::SERVICE_UNAVAILABLE,
            code: "too_many_terminals",
            message: format!("{MAX_TERMINALS} terminals are open already: close one first"),
        })?;
    let access = state.access.clone();
    // Subscribed before the upgrade, so no revocation falls in between.
    let watch = DeviceWatch::new(state.auth.clone(), &caller);
    Ok(upgrade
        .max_message_size(MAX_MESSAGE)
        .max_frame_size(MAX_MESSAGE)
        .on_upgrade(move |mut socket| async move {
            let _permit = permit;
            if let Some(headers) = headers {
                let check = super::passkeys::authorize(&state, &headers, &mut socket).await;
                if let Err(error) = check {
                    let (_, body) = error.parts();
                    finish(&mut socket, with_type(body, "error"), close_code::POLICY).await;
                    return;
                }
                if !matches!(watch.still_in().await, Ok(true)) {
                    return;
                }
            }
            run(socket, access, watch, machine, backend, name, size).await;
        }))
}

/// Watches for the end of whoever opened a terminal or screen: its device,
/// or, without one, being let in through the tunnel without signing in.
pub(super) struct DeviceWatch {
    auth: Auth,
    caller: Caller,
    revocations: broadcast::Receiver<i64>,
}

impl DeviceWatch {
    pub(super) fn new(auth: Auth, caller: &Caller) -> Self {
        DeviceWatch {
            revocations: auth.revocations(),
            auth,
            caller: caller.clone(),
        }
    }

    async fn still_in(&self) -> Result<bool, AuthError> {
        self.caller.still_in(&self.auth).await
    }

    /// Completes when it is over.
    async fn gone(mut self) {
        let device = self.caller.device.as_ref().map(|device| device.id);
        let mut check = tokio::time::interval(DEVICE_CHECK_EVERY);
        check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let recheck = tokio::select! {
                revoked = self.revocations.recv() => match revoked {
                    Ok(id) if Some(id) == device => return,
                    Ok(id) => id == ACCESS_CHANGED,
                    Err(broadcast::error::RecvError::Lagged(_)) => true,
                    Err(broadcast::error::RecvError::Closed) => {
                        // Only at shutdown: keep checking now and then.
                        self.revocations = self.auth.revocations();
                        true
                    }
                },
                _ = check.tick() => true,
            };
            // A failed check keeps the terminal: the next one decides.
            if recheck && matches!(self.still_in().await, Ok(false)) {
                return;
            }
        }
    }
}

/// Completes when whoever `watch` watches is out.
pub(super) async fn signed_out(watch: DeviceWatch) {
    watch.gone().await;
}

/// Connects, checks that the session is there, and attaches to it.
async fn open(
    access: &Access,
    machine: &Machine,
    backend: &Backend,
    name: &str,
    size: Size,
) -> ApiResult<(Session, Terminal)> {
    let session = access.session(machine).await?;
    let opened = async {
        let tmux = match backend {
            Backend::Windows(command, true) => {
                return Ok(session.open_pipe(command).await.map_err(AccessError::Ssh)?);
            }
            Backend::Tmux(path) => path,
            other => {
                let cmd = if let Backend::Windows(command, false) = other {
                    Some(command)
                } else {
                    None
                };
                return Ok(session
                    .open_terminal(cmd, size.cols, size.rows)
                    .await
                    .map_err(AccessError::Ssh)?);
            }
        };
        if !tmux::exists(&session, tmux, name).await? {
            return Err(TmuxError::NotFound.into());
        }
        let command = tmux::attach_command(tmux, name).map_err(AccessError::from)?;
        Ok(session
            .open_terminal(Some(&command), size.cols, size.rows)
            .await
            .map_err(AccessError::Ssh)?)
    }
    .await;
    match opened {
        Ok(terminal) => Ok((session, terminal)),
        Err(error) => {
            session.close().await;
            Err(error)
        }
    }
}

/// How a terminal ended.
enum End {
    /// The browser closed the WebSocket, or went silent.
    Browser(&'static str),
    /// The browser sent something that is not part of the protocol.
    BadMessage,
    /// The channel closed: tmux detached or the session ended, or the
    /// connection dropped.
    Machine,
    /// The device that opened the terminal was revoked.
    SignedOut,
}

impl End {
    fn reason(&self) -> &'static str {
        match self {
            End::Browser(reason) => reason,
            End::BadMessage => "bad message",
            End::Machine => "channel closed",
            End::SignedOut => "device signed out",
        }
    }
}

async fn run(
    mut socket: WebSocket,
    access: Access,
    watch: DeviceWatch,
    machine: Machine,
    backend: Backend,
    name: String,
    size: Size,
) {
    let (session, terminal) = match open(&access, &machine, &backend, &name, size).await {
        Ok(opened) => opened,
        Err(error) => {
            tracing::info!(
                machine = machine.name,
                session = name,
                ?error,
                "terminal not opened"
            );
            let (_, body) = error.parts();
            finish(&mut socket, with_type(body, "error"), close_code::ERROR).await;
            return;
        }
    };
    tracing::info!(machine = machine.name, session = name, "terminal attached");
    let (end, status) = bridge(
        &mut socket,
        terminal,
        signed_out(watch),
        matches!(backend, Backend::Windows(_, true)).then_some(size),
        match &backend {
            Backend::Tmux(tmux) => Some(HistorySource {
                session: &session,
                tmux,
                name: &name,
            }),
            _ => None,
        },
    )
    .await;
    tracing::info!(
        machine = machine.name,
        session = name,
        reason = end.reason(),
        "terminal closed"
    );
    match end {
        End::Browser(_) => {}
        End::BadMessage => {
            let body = json!({
                "type": "error",
                "code": "bad_message",
                "error": "the browser sent a message the terminal does not understand",
            });
            finish(&mut socket, body, close_code::POLICY).await;
        }
        End::SignedOut => {
            let body = json!({
                "type": "error",
                "code": "signed_out",
                "error": "this device was signed out",
            });
            finish(&mut socket, body, close_code::POLICY).await;
        }
        End::Machine => {
            let remaining = if let Backend::Tmux(path) = backend {
                tmux::exists(&session, &path, &name).await
            } else {
                Ok(false)
            };
            match remaining {
                Ok(exists) => {
                    let body = json!({ "type": "exit", "ended": !exists, "status": status });
                    finish(&mut socket, body, close_code::NORMAL).await;
                }
                Err(error) => {
                    let (_, body) = ApiError::from(error).parts();
                    finish(&mut socket, with_type(body, "error"), close_code::ERROR).await;
                }
            }
        }
    }
    session.close().await;
}

fn with_type(mut body: Value, kind: &str) -> Value {
    body["type"] = kind.into();
    body
}

/// Sends `message`, giving up on a browser that does not take it in time.
async fn send(socket: &mut WebSocket, message: Message) -> bool {
    matches!(
        tokio::time::timeout(SILENCE_LIMIT, socket.send(message)).await,
        Ok(Ok(()))
    )
}

/// Sends a last JSON message and closes the WebSocket.
async fn finish(socket: &mut WebSocket, body: Value, code: u16) {
    if send(socket, Message::text(body.to_string())).await {
        let frame = CloseFrame {
            code,
            reason: "".into(),
        };
        send(socket, Message::Close(Some(frame))).await;
    }
}

/// Where a terminal's history is read: on the connection it is attached with.
#[derive(Clone, Copy)]
struct HistorySource<'a> {
    session: &'a Session,
    tmux: &'a str,
    name: &'a str,
}

impl HistorySource<'_> {
    async fn answer(self, query: HistoryQuery) -> Value {
        let result = tmux::history(self.session, self.tmux, self.name, &query).await;
        let mut body = match result {
            Ok(history) => serde_json::to_value(history).unwrap_or_default(),
            Err(error) => ApiError::from(error).parts().1,
        };
        body["id"] = query.id.into();
        with_type(body, "history")
    }
}

/// Moves bytes between the WebSocket and the terminal until either ends.
/// Returns how, and the command's exit status if it reported one.
async fn bridge(
    socket: &mut WebSocket,
    terminal: Terminal,
    signed_out: impl Future<Output = ()>,
    pipe: Option<Size>,
    history: Option<HistorySource<'_>>,
) -> (End, Option<u32>) {
    let Terminal {
        reader,
        writer,
        early,
    } = terminal;
    bridge_io(
        socket,
        Reader::Ssh(reader),
        Writer::Ssh(writer),
        early,
        signed_out,
        pipe,
        history,
    )
    .await
}

enum Reader {
    Ssh(ChannelReadHalf),
    Local(OwnedReadHalf),
}

impl Reader {
    async fn wait(&mut self) -> Option<ChannelMsg> {
        match self {
            Self::Ssh(reader) => reader.wait().await,
            Self::Local(reader) => {
                let mut buf = [0; 16 * 1024];
                match reader.read(&mut buf).await {
                    Ok(n) if n > 0 => Some(ChannelMsg::Data {
                        data: Bytes::copy_from_slice(&buf[..n]),
                    }),
                    _ => None,
                }
            }
        }
    }
}

enum Writer {
    Ssh(ChannelWriteHalf<client::Msg>),
    Local(OwnedWriteHalf),
}

async fn bridge_io(
    socket: &mut WebSocket,
    mut reader: Reader,
    writer: Writer,
    early: Vec<ChannelMsg>,
    signed_out: impl Future<Output = ()>,
    pipe: Option<Size>,
    history: Option<HistorySource<'_>>,
) -> (End, Option<u32>) {
    let mut signed_out = std::pin::pin!(signed_out);
    let (queue, inputs) = mpsc::channel(INPUT_QUEUE);
    let writer = tokio::spawn(write_inputs(writer, inputs, pipe));
    let mut status = None;

    let end = 'bridge: {
        if !send(
            socket,
            Message::text(json!({ "type": "ready" }).to_string()),
        )
        .await
        {
            break 'bridge End::Browser("gone before the terminal was ready");
        }
        for message in early {
            if let ChannelMsg::Data { data } = message
                && !send(socket, Message::Binary(data)).await
            {
                break 'bridge End::Browser("stopped reading");
            }
        }
        // Read from the browser only when the last input has a place in the
        // queue: output keeps flowing while the machine is slow to take input.
        let mut pending: Option<Input> = None;
        let mut reading = None;
        let mut last_heard = Instant::now();
        let mut ping = tokio::time::interval_at(Instant::now() + PING_EVERY, PING_EVERY);
        ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                permit = queue.reserve(), if pending.is_some() => match permit {
                    Ok(permit) => permit.send(pending.take().expect("checked")),
                    Err(_) => break End::Machine,
                },
                message = socket.recv(), if pending.is_none() => {
                    last_heard = Instant::now();
                    match message {
                        Some(Ok(Message::Binary(data))) if !data.is_empty() => {
                            pending = Some(Input::Data(data));
                        }
                        Some(Ok(Message::Binary(_) | Message::Ping(_) | Message::Pong(_))) => {}
                        Some(Ok(Message::Text(text))) => match parse_control(text.as_str()) {
                            Some(Control::Resize { cols, rows }) => {
                                pending = Some(Input::Resize { cols, rows });
                            }
                            Some(Control::History(query)) => match history {
                                None => break End::BadMessage,
                                Some(source) if reading.is_none() => {
                                    reading = Some(Box::pin(source.answer(query)));
                                }
                                Some(_) => {
                                    let body = json!({
                                        "type": "history", "id": query.id, "code": "busy",
                                        "error": "the history is being read already",
                                    });
                                    if !send(socket, Message::text(body.to_string())).await {
                                        break End::Browser("stopped reading");
                                    }
                                }
                            },
                            None => break End::BadMessage,
                        },
                        Some(Ok(Message::Close(_))) | None => break End::Browser("closed"),
                        Some(Err(_)) => break End::Browser("connection failed"),
                    }
                }
                message = reader.wait() => match message {
                    Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                        if !send(socket, Message::Binary(data)).await {
                            break End::Browser("stopped reading");
                        }
                    }
                    Some(ChannelMsg::ExitStatus { exit_status }) => status = Some(exit_status),
                    Some(ChannelMsg::Close) | None => break End::Machine,
                    Some(_) => {}
                },
                answer = async { reading.as_mut().expect("checked").await }, if reading.is_some() => {
                    reading = None;
                    if !send(socket, Message::text(answer.to_string())).await {
                        break End::Browser("stopped reading");
                    }
                }
                () = &mut signed_out => break End::SignedOut,
                _ = ping.tick() => {
                    if last_heard.elapsed() > SILENCE_LIMIT {
                        break End::Browser("silent");
                    }
                    if !send(socket, Message::Ping(Bytes::new())).await {
                        break End::Browser("stopped reading");
                    }
                }
            }
        }
    };
    writer.abort();
    // In particular, release the local socket write half before sending the
    // closing frame to a stalled browser.
    let _ = writer.await;
    (end, status)
}

/// Passes the browser's input to the machine, one piece at a time.
fn pipe_frame(input: Input) -> Vec<u8> {
    let mut frame = Vec::new();
    match input {
        Input::Data(bytes) => {
            frame.extend((bytes.len() as u32).to_le_bytes());
            frame.extend(bytes);
        }
        Input::Resize { cols, rows } => {
            frame.extend([0; 4]);
            frame.extend((cols as u16).to_le_bytes());
            frame.extend((rows as u16).to_le_bytes());
        }
    }
    frame
}

async fn write_inputs(writer: Writer, mut inputs: mpsc::Receiver<Input>, pipe: Option<Size>) {
    let writer = match writer {
        Writer::Local(mut stream) => {
            while let Some(input) = inputs.recv().await {
                if stream.write_all(&pipe_frame(input)).await.is_err() {
                    break;
                }
            }
            return;
        }
        Writer::Ssh(writer) => writer,
    };
    if let Some(size) = pipe {
        if writer
            .data_bytes(pipe_frame(Input::Resize {
                cols: size.cols,
                rows: size.rows,
            }))
            .await
            .is_err()
        {
            return;
        }
        while let Some(input) = inputs.recv().await {
            if writer.data_bytes(pipe_frame(input)).await.is_err() {
                return;
            }
        }
        return;
    }
    while let Some(input) = inputs.recv().await {
        let written = match input {
            Input::Data(data) => writer.data_bytes(data).await,
            Input::Resize { cols, rows } => writer.window_change(cols, rows, 0, 0).await,
        };
        if written.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_pipe_framing_separates_resizes_from_input() {
        assert_eq!(
            pipe_frame(Input::Resize {
                cols: 300,
                rows: 30
            }),
            [0, 0, 0, 0, 44, 1, 30, 0]
        );
        assert_eq!(
            pipe_frame(Input::Data(vec![0, 255].into())),
            [2, 0, 0, 0, 0, 255]
        );
    }

    #[test]
    fn only_valid_resizes_are_understood() {
        assert_eq!(
            parse_control(r#"{"type":"resize","cols":120,"rows":40}"#),
            Some(Control::Resize {
                cols: 120,
                rows: 40
            })
        );
        for bad in [
            r#"{"type":"resize","cols":0,"rows":40}"#,
            r#"{"type":"resize","cols":120,"rows":501}"#,
            r#"{"type":"resize","cols":120}"#,
            r#"{"type":"resize","cols":120,"rows":40,"x":1}"#,
            r#"{"type":"history","id":1,"count":0}"#,
            r#"{"type":"history","id":1,"count":10,"pane":"x"}"#,
            r#"{"type":"input","data":"ls"}"#,
            r#"{"cols":120,"rows":40}"#,
            "resize",
        ] {
            assert_eq!(parse_control(bad), None, "{bad}");
        }
    }
}
