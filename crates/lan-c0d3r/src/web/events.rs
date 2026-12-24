//! Read-only control socket. A single on-demand producer shares machine,
//! runner and session observations between tabs. It never accepts commands.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade, close_code};
use axum::extract::{Extension, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;

use super::api::{AppState, MachineView, machine_views};
use super::auth::Caller;
use super::sessions::read_sessions;
use crate::access::SshState;
use crate::auth::Via;
use crate::machines::Machine;
use crate::probe::{Reachability, Status};
use crate::tmux::TmuxSession;

const MACHINE_INTERVAL: Duration = Duration::from_secs(3);
const SESSION_INTERVAL: Duration = Duration::from_secs(15);
const SESSION_MAX_AGE: Duration = Duration::from_secs(30);
const SESSION_TIMEOUT: Duration = Duration::from_secs(12);
const MAX_SESSION_READS: usize = 4;
const MAX_CONNECTIONS: usize = 32;
// The proxy authorizes a WebSocket upgrade, not its later messages. Require
// periodic fresh upgrades on tunnel listeners, including when TOTP is off.
// A rejected renewal cannot turn an already open socket into perpetual access.
const TUNNEL_LEASE: Duration = Duration::from_secs(30);
const SEND_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone)]
pub(super) struct Hub {
    inner: Arc<Mutex<Inner>>,
    connections: Arc<Semaphore>,
}

struct Inner {
    running: bool,
    updates: watch::Sender<Option<Arc<str>>>,
}

impl Default for Hub {
    fn default() -> Self {
        let (updates, _) = watch::channel(None);
        Self {
            inner: Arc::new(Mutex::new(Inner {
                running: false,
                updates,
            })),
            connections: Arc::new(Semaphore::new(MAX_CONNECTIONS)),
        }
    }
}

impl Hub {
    fn subscribe(&self, state: AppState) -> watch::Receiver<Option<Arc<str>>> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let receiver = inner.updates.subscribe();
        if !inner.running {
            inner.running = true;
            let hub = self.clone();
            tokio::spawn(async move { hub.produce(state).await });
        }
        receiver
    }

    fn publish(&self, text: Option<Arc<str>>) {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.updates.send_replace(text);
    }

    fn still_watched(&self) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.updates.receiver_count() > 0 {
            true
        } else {
            inner.running = false;
            inner.updates.send_replace(None);
            false
        }
    }

    async fn produce(&self, state: AppState) {
        let mut ticker = tokio::time::interval(MACHINE_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut entries: HashMap<i64, SessionEntry> = HashMap::new();
        let mut jobs = JoinSet::new();
        let mut pending = HashMap::new();
        while self.still_watched() {
            ticker.tick().await;
            if !self.still_watched() {
                break;
            }
            // Drain completed reads. A result from a changed machine must not
            // be reused for its new SSH target.
            while let Some(result) = jobs.try_join_next_with_id() {
                let (task, (machine, result, observed_at)) = match result {
                    Ok(result) => result,
                    Err(error) => {
                        pending.remove(&error.id());
                        continue;
                    }
                };
                let machine: Machine = machine;
                pending.remove(&task);
                if let Some(entry) = entries.get_mut(&machine.id)
                    && entry.machine == machine
                {
                    entry.result = result;
                    entry.observed_at = observed_at;
                    entry.completed = Some(Instant::now());
                }
            }

            let Ok(Ok(mut machines)) =
                tokio::time::timeout(MACHINE_INTERVAL, machine_views(&state)).await
            else {
                // A failed DB read must not look like a verified empty list.
                self.publish(None);
                continue;
            };
            let now = crate::db::unix_now();
            for view in &mut machines {
                // A cached probe from before the browser opened is not live.
                if view
                    .status
                    .checked_at
                    .is_some_and(|at| now.saturating_sub(at) > 45)
                {
                    view.status = Status::unknown();
                }
            }
            entries.retain(|id, _| machines.iter().any(|v| v.machine.id == *id));
            for view in &machines {
                let machine = &view.machine;
                let ready = view.status.state == Reachability::Online
                    && view.ssh.state == SshState::Ready
                    && view
                        .ssh
                        .capabilities
                        .as_ref()
                        .is_some_and(|d| d.capabilities.tools.tmux.is_some());
                if !ready {
                    entries.remove(&machine.id);
                    continue;
                }
                let entry = entries
                    .entry(machine.id)
                    .or_insert_with(|| SessionEntry::new(machine));
                if entry.machine != *machine {
                    *entry = SessionEntry::new(machine);
                }
                if jobs.len() >= MAX_SESSION_READS
                    || pending.values().any(|id| *id == machine.id)
                    || entry
                        .completed
                        .is_some_and(|at| at.elapsed() < SESSION_INTERVAL)
                {
                    continue;
                }
                let id = machine.id;
                let machine = machine.clone();
                let state = state.clone();
                let task = jobs.spawn(async move {
                    let result =
                        tokio::time::timeout(SESSION_TIMEOUT, read_sessions(&state, &machine))
                            .await
                            .ok()
                            .and_then(Result::ok);
                    (machine, result, crate::db::unix_now())
                });
                pending.insert(task.id(), id);
            }

            let sessions: Vec<_> = machines
                .iter()
                .map(|view| {
                    let entry = entries.get(&view.machine.id);
                    let fresh = entry
                        .filter(|e| e.completed.is_some_and(|at| at.elapsed() < SESSION_MAX_AGE));
                    SessionView {
                        machine_id: view.machine.id,
                        observed_at: fresh.map_or(0, |e| e.observed_at),
                        sessions: fresh.and_then(|e| e.result.as_deref()),
                    }
                })
                .collect();
            let frame = Snapshot {
                kind: "snapshot",
                machines: &machines,
                sessions,
            };
            self.publish(serde_json::to_string(&frame).ok().map(Arc::from));
        }
        jobs.abort_all();
    }
}

struct SessionEntry {
    machine: Machine,
    result: Option<Vec<TmuxSession>>,
    completed: Option<Instant>,
    observed_at: i64,
}

impl SessionEntry {
    fn new(machine: &Machine) -> Self {
        Self {
            machine: machine.clone(),
            result: None,
            completed: None,
            observed_at: 0,
        }
    }
}

#[derive(Serialize)]
struct SessionView<'a> {
    machine_id: i64,
    observed_at: i64,
    // null is not an empty list: the machine has not supplied a fresh answer.
    sessions: Option<&'a [TmuxSession]>,
}

#[derive(Serialize)]
struct Snapshot<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    machines: &'a [MachineView],
    sessions: Vec<SessionView<'a>>,
}

pub(super) async fn connect(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    upgrade: WebSocketUpgrade,
) -> Response {
    let Ok(permit) = state.events.connections.clone().try_acquire_owned() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    upgrade
        .max_message_size(1024)
        .max_frame_size(1024)
        .on_upgrade(move |socket| async move {
            let _permit = permit;
            run(state, caller, socket).await;
        })
}

async fn authorized(state: &AppState, caller: &Caller) -> bool {
    if let Some(device) = &caller.device {
        return matches!(state.auth.is_device(device.id).await, Ok(true));
    }
    matches!(state.auth.is_set_up().await, Ok(true))
        && !state.auth.device_required(caller.via).await
}

async fn run(state: AppState, caller: Caller, mut socket: WebSocket) {
    // Drop the reader and its subscription at the lease boundary, even during
    // a slow authorization/database check or an in-flight send.
    if caller.via == Via::Tunnel {
        if tokio::time::timeout(TUNNEL_LEASE, stream(&state, &caller, &mut socket))
            .await
            .is_err()
        {
            let _ = tokio::time::timeout(
                SEND_TIMEOUT,
                socket.send(Message::Close(Some(CloseFrame {
                    code: close_code::NORMAL,
                    reason: "renew access".into(),
                }))),
            )
            .await;
        }
    } else {
        stream(&state, &caller, &mut socket).await;
    }
}

async fn stream(state: &AppState, caller: &Caller, socket: &mut WebSocket) {
    // Listen before the check, so a revocation can't fall between it and the
    // subscription. Every emission also revalidates the device and TOTP mode.
    let mut revocations = state.auth.revocations();
    if !authorized(state, caller).await {
        return;
    }
    let mut updates = state.events.subscribe(state.clone());
    let mut send_snapshot = true;
    loop {
        if send_snapshot {
            send_snapshot = false;
            let next = updates.borrow_and_update().clone();
            if let Some(text) = next
                && (!authorized(state, caller).await
                    || !matches!(
                        tokio::time::timeout(
                            SEND_TIMEOUT,
                            socket.send(Message::Text(text.to_string().into()))
                        )
                        .await,
                        Ok(Ok(()))
                    ))
            {
                return;
            }
        }
        tokio::select! {
            biased;
            revoked = revocations.recv() => {
                if revoked.is_err() || !authorized(state, caller).await {
                    return;
                }
            }
            message = socket.recv() => match message {
                // WebSocket ping/pong is handled by axum. No application input
                // is accepted (including subscription/command RPCs).
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                _ => return,
            },
            changed = updates.changed() => {
                if changed.is_err() || updates.borrow().is_none() {
                    return;
                }
                send_snapshot = true;
            }
        }
    }
}
