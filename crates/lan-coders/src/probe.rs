//! Reachability: is a machine up, and is its SSH server answering?
//!
//! A probe resolves the host, opens a TCP connection to the SSH port, reads
//! the server's identification line, sends one back and closes. Nothing is
//! authenticated, so no key or password is involved.
//!
//! Machines are only probed while someone is looking (the UI lists them), or
//! for a few minutes after a wake. An idle gateway leaves the machines alone:
//! no log lines on their side, and nothing that could keep a Mac from
//! sleeping (see docs/machine-setup.md, Bonjour Sleep Proxy).

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::db::Db;
use crate::machines::Machine;
use crate::net;

/// How long each step of a probe may take.
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(2);
const CONNECT_TIMEOUT: Duration = Duration::from_millis(1500);
const BANNER_TIMEOUT: Duration = Duration::from_secs(2);

/// The UI polls every few seconds; it counts as looking for this long.
pub const WATCH_WINDOW: Duration = Duration::from_secs(30);
/// How often a machine is probed while someone is looking.
pub const WATCH_INTERVAL: Duration = Duration::from_secs(15);
/// After a wake, probe often for this long, so the UI sees the machine come up.
pub const WAKE_WINDOW: Duration = Duration::from_secs(180);
pub const WAKE_INTERVAL: Duration = Duration::from_secs(3);

/// The identification line sent back to the SSH server, so that it logs a
/// closed connection rather than a client that never identified itself.
const IDENTIFICATION: &[u8] = b"SSH-2.0-lan-coders-probe\r\n";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reachability {
    /// Not checked yet.
    Unknown,
    /// An SSH server answered.
    Online,
    /// The machine answered, but nothing that speaks SSH is on the port.
    NoSsh,
    /// No answer: asleep, off, or not on the network.
    Offline,
    /// The host name does not resolve.
    Unresolved,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Status {
    pub state: Reachability,
    /// When the last probe finished, in seconds since the Unix epoch.
    pub checked_at: Option<i64>,
    /// How long the TCP connection took to open.
    pub latency_ms: Option<u64>,
    /// The address the host resolved to.
    pub address: Option<IpAddr>,
    /// The SSH server's identification line, made printable.
    pub ssh_banner: Option<String>,
    /// What went wrong, for anything but `online`.
    pub detail: Option<String>,
    /// The MAC address the gateway's neighbor table holds for `address`.
    pub seen_mac: Option<String>,
    /// A wake was sent in the last few minutes.
    pub waking: bool,
}

impl Status {
    pub fn unknown() -> Self {
        Status {
            state: Reachability::Unknown,
            checked_at: None,
            latency_ms: None,
            address: None,
            ssh_banner: None,
            detail: None,
            seen_mac: None,
            waking: false,
        }
    }

    fn with(state: Reachability, address: Option<IpAddr>, detail: impl Into<String>) -> Self {
        Status {
            state,
            checked_at: Some(unix_now()),
            address,
            detail: Some(detail.into()),
            ..Status::unknown()
        }
    }
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}

/// Probes `host:port` once.
pub async fn probe(host: &str, port: u16) -> Status {
    let address = match resolve(host, port).await {
        Ok(address) => address,
        Err(detail) => return Status::with(Reachability::Unresolved, None, detail),
    };
    let ip = Some(address.ip());
    let started = Instant::now();
    let mut stream = match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(address)).await
    {
        Err(_) => return Status::with(Reachability::Offline, ip, "no answer (timed out)"),
        Ok(Err(error)) if error.kind() == std::io::ErrorKind::ConnectionRefused => {
            return Status::with(
                Reachability::NoSsh,
                ip,
                "connection refused: is the SSH server on?",
            );
        }
        Ok(Err(error)) => return Status::with(Reachability::Offline, ip, error.to_string()),
        Ok(Ok(stream)) => stream,
    };
    let latency_ms = Some(started.elapsed().as_millis() as u64);

    let mut other_lines = false;
    let banner =
        tokio::time::timeout(BANNER_TIMEOUT, read_line(&mut stream, &mut other_lines)).await;
    let status = match banner {
        Ok(Ok(line)) if line.starts_with("SSH-") => {
            let _ = stream.write_all(IDENTIFICATION).await;
            Status {
                state: Reachability::Online,
                checked_at: Some(unix_now()),
                latency_ms,
                address: ip,
                ssh_banner: Some(line),
                ..Status::unknown()
            }
        }
        Ok(Ok(_)) => Status::with(
            Reachability::NoSsh,
            ip,
            "the port answered, but not with SSH",
        ),
        Ok(Err(error)) => Status::with(
            Reachability::NoSsh,
            ip,
            format!("the connection failed: {error}"),
        ),
        Err(_) if other_lines => Status::with(
            Reachability::NoSsh,
            ip,
            "the port answered, but not with SSH",
        ),
        Err(_) => Status::with(
            Reachability::NoSsh,
            ip,
            "the port answered, but sent nothing",
        ),
    };
    let _ = stream.shutdown().await;
    Status {
        latency_ms,
        ..status
    }
}

/// Resolves `host`, preferring IPv4: Wake-on-LAN and the neighbor table are
/// IPv4 only.
async fn resolve(host: &str, port: u16) -> Result<SocketAddr, String> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, port));
    }
    let lookup = tokio::time::timeout(RESOLVE_TIMEOUT, tokio::net::lookup_host((host, port)));
    let addresses: Vec<SocketAddr> = match lookup.await {
        Err(_) => return Err(format!("could not resolve {host} (timed out)")),
        Ok(Err(error)) => return Err(format!("could not resolve {host}: {error}")),
        Ok(Ok(addresses)) => addresses.collect(),
    };
    addresses
        .iter()
        .find(|address| address.is_ipv4())
        .or(addresses.first())
        .copied()
        .ok_or_else(|| format!("{host} has no address"))
}

/// Reads the server's identification line (RFC 4253, section 4.2: at most
/// 255 bytes). Servers may send other lines first: those are skipped, and
/// `other_lines` tells whether there were any.
async fn read_line(stream: &mut TcpStream, other_lines: &mut bool) -> std::io::Result<String> {
    let mut buffer = Vec::with_capacity(256);
    let mut byte = [0u8; 1];
    loop {
        if stream.read(&mut byte).await? == 0 {
            return Ok(printable(&buffer));
        }
        if byte[0] == b'\n' {
            let line = printable(&buffer);
            if line.starts_with("SSH-") {
                return Ok(line);
            }
            *other_lines = true;
            buffer.clear();
        } else if buffer.len() < 255 {
            buffer.push(byte[0]);
        } else {
            return Ok(printable(&buffer));
        }
    }
}

/// Remote input, shown in the UI and the logs: printable ASCII only.
fn printable(bytes: &[u8]) -> String {
    let bytes = bytes.strip_suffix(b"\r").unwrap_or(bytes);
    bytes
        .iter()
        .map(|&byte| {
            if (0x20..0x7f).contains(&byte) {
                byte as char
            } else {
                '?'
            }
        })
        .collect::<String>()
        .trim()
        .to_string()
}

/// Probes a machine and looks up the MAC address the gateway sees for it.
pub async fn check(machine: &Machine) -> Status {
    let mut status = probe(&machine.host, machine.ssh_port).await;
    if let Some(IpAddr::V4(address)) = status.address {
        status.seen_mac = net::read_neighbors()
            .into_iter()
            .find(|neighbor| neighbor.address == address)
            .map(|neighbor| neighbor.mac.to_string());
    }
    status
}

/// The latest status of every machine, and what decides when to probe next.
#[derive(Clone, Default)]
pub struct StatusBoard {
    inner: Arc<Mutex<Board>>,
}

#[derive(Default)]
struct Board {
    entries: HashMap<i64, Entry>,
    watched_until: Option<Instant>,
}

struct Entry {
    /// What the status is about: a host or port change makes it stale.
    target: (String, u16),
    status: Status,
    probed_at: Option<Instant>,
    probing: bool,
    waking_until: Option<Instant>,
}

impl Entry {
    fn new(machine: &Machine) -> Self {
        Entry {
            target: (machine.host.clone(), machine.ssh_port),
            status: Status::unknown(),
            probed_at: None,
            probing: false,
            waking_until: None,
        }
    }

    fn is_waking(&self, now: Instant) -> bool {
        self.waking_until.is_some_and(|until| now < until)
    }
}

impl StatusBoard {
    fn board(&self) -> std::sync::MutexGuard<'_, Board> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The entry for `machine`, reset if the machine's host or port changed.
    fn entry<'a>(board: &'a mut Board, machine: &Machine) -> &'a mut Entry {
        let entry = board
            .entries
            .entry(machine.id)
            .or_insert_with(|| Entry::new(machine));
        if entry.target != (machine.host.clone(), machine.ssh_port) {
            *entry = Entry::new(machine);
        }
        entry
    }

    pub fn status(&self, machine: &Machine) -> Status {
        self.status_at(machine, Instant::now())
    }

    fn status_at(&self, machine: &Machine, now: Instant) -> Status {
        let mut board = self.board();
        let entry = Self::entry(&mut board, machine);
        Status {
            waking: entry.is_waking(now),
            ..entry.status.clone()
        }
    }

    /// Someone is looking at the machines: keep their statuses fresh.
    pub fn watch(&self) {
        self.watch_at(Instant::now());
    }

    fn watch_at(&self, now: Instant) {
        self.board().watched_until = Some(now + WATCH_WINDOW);
    }

    /// A wake was just sent to `machine`: probe it often for a while.
    pub fn woken(&self, machine: &Machine) {
        self.woken_at(machine, Instant::now());
    }

    fn woken_at(&self, machine: &Machine, now: Instant) {
        let mut board = self.board();
        Self::entry(&mut board, machine).waking_until = Some(now + WAKE_WINDOW);
    }

    /// Records a probe's result. Online ends the wake window.
    pub fn record(&self, machine: &Machine, status: Status) {
        self.record_at(machine, status, Instant::now());
    }

    fn record_at(&self, machine: &Machine, status: Status, now: Instant) {
        let mut board = self.board();
        let entry = Self::entry(&mut board, machine);
        if status.state == Reachability::Online {
            entry.waking_until = None;
        }
        entry.status = status;
        // A scheduled probe's clock started when it was taken (`take_due`),
        // so intervals do not drift by however long probes take. A probe on
        // demand restarts it.
        if !entry.probing {
            entry.probed_at = Some(now);
        }
        entry.probing = false;
    }

    /// Whether the prober has anything to do: someone is looking, or a wake
    /// is in progress.
    fn is_active(&self, now: Instant) -> bool {
        let board = self.board();
        board.watched_until.is_some_and(|until| now < until)
            || board.entries.values().any(|entry| entry.is_waking(now))
    }

    /// The machines due for a probe, marked as being probed. Forgets machines
    /// that are no longer registered.
    fn take_due(&self, machines: &[Machine], now: Instant) -> Vec<Machine> {
        let mut board = self.board();
        let registered: HashSet<i64> = machines.iter().map(|machine| machine.id).collect();
        board.entries.retain(|id, _| registered.contains(id));
        let watched = board.watched_until.is_some_and(|until| now < until);

        let mut due = Vec::new();
        for machine in machines {
            let entry = Self::entry(&mut board, machine);
            if entry.probing {
                continue;
            }
            let interval = if entry.is_waking(now) {
                WAKE_INTERVAL
            } else if watched {
                WATCH_INTERVAL
            } else {
                continue;
            };
            // Half a tick of slack: ticks come a little late, and a probe
            // taken late must not push the next one a whole tick further.
            if entry
                .probed_at
                .is_none_or(|probed_at| now + TICK / 2 >= probed_at + interval)
            {
                entry.probing = true;
                entry.probed_at = Some(now);
                due.push(machine.clone());
            }
        }
        due
    }
}

/// How often the prober looks for due machines.
const TICK: Duration = Duration::from_secs(1);

/// Probes machines in the background, forever.
pub async fn run(db: Db, board: StatusBoard) {
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let now = Instant::now();
        if !board.is_active(now) {
            continue;
        }
        let machines = match db.list_machines().await {
            Ok(machines) => machines,
            Err(error) => {
                tracing::warn!(%error, "could not list machines to probe");
                continue;
            }
        };
        for machine in board.take_due(&machines, now) {
            let board = board.clone();
            tokio::spawn(async move {
                let status = check(&machine).await;
                tracing::debug!(machine = machine.name, state = ?status.state, "probed");
                board.record(&machine, status);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machines::PowerMethod;
    use tokio::net::TcpListener;

    fn machine(id: i64, host: &str, port: u16) -> Machine {
        Machine {
            id,
            name: format!("m{id}"),
            host: host.to_string(),
            ssh_port: port,
            ssh_user: "coder".into(),
            mac: None,
            power_method: PowerMethod::Wol,
            wol_target: None,
            wol_port: None,
            created_at: 0,
            updated_at: 0,
        }
    }

    /// A server that sends `greeting` to whoever connects, then reads what
    /// comes back until the client closes.
    async fn server(greeting: &'static [u8]) -> (u16, tokio::task::JoinHandle<Vec<u8>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            stream.write_all(greeting).await.unwrap();
            let mut received = Vec::new();
            let _ = stream.read_to_end(&mut received).await;
            received
        });
        (port, handle)
    }

    /// A server that sends `greeting` and hangs up.
    async fn hang_up_server(greeting: &'static [u8]) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            stream.write_all(greeting).await.unwrap();
        });
        port
    }

    #[tokio::test]
    async fn an_ssh_server_is_online() {
        let (port, received) = server(b"SSH-2.0-OpenSSH_9.6\r\n").await;
        let status = probe("127.0.0.1", port).await;
        assert_eq!(status.state, Reachability::Online, "{status:?}");
        assert_eq!(status.ssh_banner.as_deref(), Some("SSH-2.0-OpenSSH_9.6"));
        assert_eq!(status.address, Some("127.0.0.1".parse().unwrap()));
        assert!(status.latency_ms.is_some() && status.checked_at.is_some());
        assert_eq!(
            received.await.unwrap(),
            IDENTIFICATION,
            "identifies itself, then closes"
        );
    }

    #[tokio::test]
    async fn lines_before_the_identification_are_skipped() {
        let (port, _) = server(b"Welcome\r\n\x1b[31mhi\r\nSSH-2.0-Custom\x07\r\n").await;
        let status = probe("127.0.0.1", port).await;
        assert_eq!(status.state, Reachability::Online);
        assert_eq!(
            status.ssh_banner.as_deref(),
            Some("SSH-2.0-Custom?"),
            "control bytes masked"
        );
    }

    #[tokio::test]
    async fn something_else_on_the_port_is_no_ssh() {
        let port = hang_up_server(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
        let status = probe("127.0.0.1", port).await;
        assert_eq!(status.state, Reachability::NoSsh, "{status:?}");
        assert!(status.latency_ms.is_some());
        assert_eq!(
            status.detail.as_deref(),
            Some("the port answered, but not with SSH")
        );
    }

    #[tokio::test]
    async fn a_closed_port_is_no_ssh() {
        let port = TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let status = probe("127.0.0.1", port).await;
        assert_eq!(status.state, Reachability::NoSsh, "{status:?}");
        assert!(status.detail.unwrap().contains("refused"));
    }

    #[tokio::test]
    async fn unresolvable_names() {
        let status = probe("no-such-host.invalid", 22).await;
        assert_eq!(status.state, Reachability::Unresolved, "{status:?}");
        assert_eq!(status.address, None);
    }

    #[test]
    fn remote_text_is_made_printable() {
        assert_eq!(printable(b"SSH-2.0-x\r"), "SSH-2.0-x");
        assert_eq!(printable(b"a\x1b[0mb\xff"), "a?[0mb?");
    }

    #[test]
    fn idle_boards_probe_nothing() {
        let board = StatusBoard::default();
        let now = Instant::now();
        let machines = [machine(1, "10.0.0.1", 22)];
        assert!(!board.is_active(now));
        assert!(board.take_due(&machines, now).is_empty());
    }

    #[test]
    fn watched_machines_are_probed_every_watch_interval() {
        let board = StatusBoard::default();
        let start = Instant::now();
        let machines = [machine(1, "10.0.0.1", 22), machine(2, "10.0.0.2", 22)];
        board.watch_at(start);
        assert!(board.is_active(start));

        assert_eq!(
            board.take_due(&machines, start).len(),
            2,
            "never probed: due now"
        );
        assert!(board.take_due(&machines, start).is_empty(), "in flight");
        board.record_at(
            &machines[0],
            Status::with(Reachability::Offline, None, "x"),
            start,
        );
        board.record_at(
            &machines[1],
            Status::with(Reachability::Offline, None, "x"),
            start,
        );

        let later = start + WATCH_INTERVAL - Duration::from_secs(1);
        assert!(board.take_due(&machines, later).is_empty());
        let later = start + WATCH_INTERVAL;
        board.watch_at(later);
        assert_eq!(board.take_due(&machines, later).len(), 2);

        let after_window = later + WATCH_WINDOW;
        assert!(!board.is_active(after_window));
    }

    #[test]
    fn slow_probes_do_not_stretch_the_interval() {
        let board = StatusBoard::default();
        let start = Instant::now();
        let machines = [machine(1, "10.0.0.1", 22)];
        board.woken_at(&machines[0], start);
        assert_eq!(board.take_due(&machines, start).len(), 1);
        // The probe takes 1.5 s; the next is still due 3 s after it started,
        // even on a tick that comes a few milliseconds early.
        let finished = start + Duration::from_millis(1500);
        board.record_at(
            &machines[0],
            Status::with(Reachability::Offline, None, "x"),
            finished,
        );
        let next_tick = start + WAKE_INTERVAL - Duration::from_millis(5);
        assert_eq!(board.take_due(&machines, next_tick).len(), 1);
    }

    #[test]
    fn a_check_on_demand_restarts_the_clock() {
        let board = StatusBoard::default();
        let start = Instant::now();
        let machines = [machine(1, "10.0.0.1", 22)];
        board.watch_at(start);
        let checked = start + Duration::from_secs(1);
        board.record_at(
            &machines[0],
            Status::with(Reachability::Offline, None, "x"),
            checked,
        );
        assert!(
            board
                .take_due(&machines, checked + Duration::from_secs(1))
                .is_empty()
        );
        board.watch_at(checked + WATCH_INTERVAL);
        assert_eq!(board.take_due(&machines, checked + WATCH_INTERVAL).len(), 1);
    }

    #[test]
    fn woken_machines_are_probed_often_until_online() {
        let board = StatusBoard::default();
        let start = Instant::now();
        let machines = [machine(1, "10.0.0.1", 22), machine(2, "10.0.0.2", 22)];
        board.woken_at(&machines[0], start);
        assert!(board.status_at(&machines[0], start).waking);
        assert!(board.is_active(start));

        let due = board.take_due(&machines, start);
        assert_eq!(
            due.iter().map(|m| m.id).collect::<Vec<_>>(),
            vec![1],
            "only the woken one"
        );
        board.record_at(
            &machines[0],
            Status::with(Reachability::Offline, None, "x"),
            start,
        );
        assert_eq!(board.take_due(&machines, start + WAKE_INTERVAL).len(), 1);

        let online = Status {
            state: Reachability::Online,
            ..Status::unknown()
        };
        board.record_at(&machines[0], online, start + WAKE_INTERVAL);
        assert!(!board.status_at(&machines[0], start + WAKE_INTERVAL).waking);
        assert!(!board.is_active(start + WAKE_INTERVAL));
    }

    #[test]
    fn host_changes_and_deletions_reset_statuses() {
        let board = StatusBoard::default();
        let now = Instant::now();
        let original = machine(1, "10.0.0.1", 22);
        board.record_at(
            &original,
            Status::with(Reachability::Offline, None, "x"),
            now,
        );
        assert_eq!(board.status_at(&original, now).state, Reachability::Offline);

        let moved = machine(1, "10.0.0.9", 22);
        assert_eq!(board.status_at(&moved, now).state, Reachability::Unknown);

        board.record_at(&moved, Status::with(Reachability::Offline, None, "x"), now);
        board.take_due(&[], now);
        assert!(board.board().entries.is_empty());
    }
}
