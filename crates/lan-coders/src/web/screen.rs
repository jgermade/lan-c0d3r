//! A browser remote screen (noVNC) attached to a machine's local VNC server:
//! `GET /api/machines/{id}/screen`, upgraded to a WebSocket.
//!
//! Binary frames carry raw RFB bytes in both directions, forwarded over an SSH
//! `direct-tcpip` channel strictly to `127.0.0.1:5900` (STACK.md, security
//! invariant 10). VNC credentials are typed in the browser and never stored or
//! inspected by lan-coders.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use axum::Extension;
use axum::extract::rejection::PathRejection;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade, close_code};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use russh::ChannelMsg;
use tokio::sync::mpsc;
use tokio::time::Instant;

use super::api::{ApiError, ApiResult, AppState};
use super::auth::Caller;
use super::terminal::{DeviceWatch, signed_out};
use crate::access::{Access, AccessError};
use crate::machines::Machine;
use crate::ssh::{Session, TcpChannel};

const VNC_HOST: &str = "127.0.0.1";
const VNC_PORT: u32 = 5900;
/// Largest RFB frame accepted from the browser (e.g. clipboard paste).
const MAX_MESSAGE: usize = 4 << 20;
const PING_EVERY: Duration = Duration::from_secs(30);
const SILENCE_LIMIT: Duration = Duration::from_secs(75);
const WRITE_QUEUE: usize = 32;

pub async fn attach(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    id: Result<Path<i64>, PathRejection>,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> ApiResult<Response> {
    let machine = state.machine(id).await?;
    let upgrade = upgrade.map_err(|rejection| ApiError::BadRequest {
        status: rejection.status(),
        message: rejection.body_text(),
    })?;
    let permit = Arc::clone(&state.terminals)
        .try_acquire_owned()
        .map_err(|_| ApiError::Coded {
            status: StatusCode::SERVICE_UNAVAILABLE,
            code: "too_many_terminals",
            message: "too many terminals or screens are open: close one first".into(),
        })?;
    let access = state.access.clone();
    let watch = caller
        .device
        .map(|device| DeviceWatch::new(state.auth.clone(), device.id));
    Ok(upgrade
        .protocols(["binary"])
        .max_message_size(MAX_MESSAGE)
        .max_frame_size(MAX_MESSAGE)
        .on_upgrade(move |socket| async move {
            let _permit = permit;
            run(socket, access, watch, machine).await;
        }))
}

async fn open(access: &Access, machine: &Machine) -> ApiResult<(Session, TcpChannel)> {
    let session = access.session(machine).await?;
    match session.open_direct_tcpip(VNC_HOST, VNC_PORT).await {
        Ok(channel) => Ok((session, channel)),
        Err(error) => {
            session.close().await;
            Err(AccessError::Ssh(error).into())
        }
    }
}

enum End {
    Browser(&'static str),
    BadMessage,
    Machine,
    SignedOut,
}

impl End {
    fn reason(&self) -> &'static str {
        match self {
            End::Browser(reason) => reason,
            End::BadMessage => "unexpected text message",
            End::Machine => "VNC connection closed",
            End::SignedOut => "device signed out",
        }
    }
}

async fn run(mut socket: WebSocket, access: Access, watch: Option<DeviceWatch>, machine: Machine) {
    let (session, channel) = match open(&access, &machine).await {
        Ok(opened) => opened,
        Err(error) => {
            tracing::info!(machine = machine.name, ?error, "screen not opened");
            let (_, body) = error.parts();
            let reason = body["error"]
                .as_str()
                .unwrap_or("could not reach VNC on 127.0.0.1:5900");
            close_with(&mut socket, close_code::ERROR, reason).await;
            return;
        }
    };
    tracing::info!(machine = machine.name, "screen attached");
    let end = bridge(&mut socket, channel, signed_out(watch)).await;
    tracing::info!(
        machine = machine.name,
        reason = end.reason(),
        "screen closed"
    );
    match end {
        End::Browser(_) => {}
        End::BadMessage => close_with(&mut socket, close_code::POLICY, end.reason()).await,
        End::SignedOut => close_with(&mut socket, close_code::POLICY, end.reason()).await,
        End::Machine => close_with(&mut socket, close_code::NORMAL, end.reason()).await,
    }
    session.close().await;
}

async fn send(socket: &mut WebSocket, message: Message) -> bool {
    matches!(
        tokio::time::timeout(SILENCE_LIMIT, socket.send(message)).await,
        Ok(Ok(()))
    )
}

async fn close_with(socket: &mut WebSocket, code: u16, reason: &str) {
    // RFC 6455 limits close reasons to 123 UTF-8 bytes.
    let mut end = reason.len().min(123);
    while end > 0 && !reason.is_char_boundary(end) {
        end -= 1;
    }
    let frame = CloseFrame {
        code,
        reason: reason[..end].to_string().into(),
    };
    let _ = send(socket, Message::Close(Some(frame))).await;
}

async fn bridge(
    socket: &mut WebSocket,
    channel: TcpChannel,
    signed_out: impl Future<Output = ()>,
) -> End {
    let mut signed_out = std::pin::pin!(signed_out);
    let TcpChannel { mut reader, writer } = channel;
    let (tx, mut rx) = mpsc::channel::<Vec<u8>>(WRITE_QUEUE);
    let writer_task = tokio::spawn(async move {
        while let Some(bytes) = rx.recv().await {
            if writer.data(bytes.as_slice()).await.is_err() {
                break;
            }
        }
        let _ = writer.eof().await;
    });

    let mut ping = tokio::time::interval(PING_EVERY);
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ping.tick().await;
    let mut last_seen = Instant::now();
    let mut pending: Option<Vec<u8>> = None;

    let end = loop {
        tokio::select! {
            _ = &mut signed_out => break End::SignedOut,
            Ok(permit) = tx.reserve(), if pending.is_some() => {
                permit.send(pending.take().unwrap());
            }
            incoming = socket.recv(), if pending.is_none() => match incoming {
                Some(Ok(Message::Binary(bytes))) => {
                    last_seen = Instant::now();
                    if !bytes.is_empty() {
                        pending = Some(bytes.to_vec());
                    }
                }
                Some(Ok(Message::Text(_))) => break End::BadMessage,
                Some(Ok(Message::Ping(payload))) => {
                    last_seen = Instant::now();
                    if !send(socket, Message::Pong(payload)).await {
                        break End::Browser("stopped reading");
                    }
                }
                Some(Ok(Message::Pong(_))) => last_seen = Instant::now(),
                Some(Ok(Message::Close(_))) | None => break End::Browser("closed"),
                Some(Err(_)) => break End::Browser("connection failed"),
            },
            message = reader.wait() => match message {
                Some(ChannelMsg::Data { data }) => {
                    if !send(socket, Message::Binary(data.to_vec().into())).await {
                        break End::Browser("stopped reading");
                    }
                }
                Some(ChannelMsg::Eof | ChannelMsg::Close) | None => break End::Machine,
                Some(_) => {}
            },
            _ = ping.tick() => {
                if last_seen.elapsed() >= SILENCE_LIMIT {
                    break End::Browser("silent");
                }
                if !send(socket, Message::Ping(Vec::new().into())).await {
                    break End::Browser("stopped reading");
                }
            }
        }
    };

    drop(tx);
    let _ = writer_task.await;
    end
}
