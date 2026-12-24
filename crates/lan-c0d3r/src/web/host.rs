//! Read-only Linux host metrics. Missing files leave individual readings unavailable.
use axum::{Json, http::StatusCode};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    fs,
    net::IpAddr,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

#[derive(Clone, Serialize)]
pub(super) struct Host {
    hostname: Option<String>,
    os: String,
    arch: &'static str,
    kernel: Option<String>,
    uptime: Option<u64>,
    cores: usize,
    core_usage: Vec<Core>,
    history: Vec<Point>,
    cpu: Option<f64>,
    temperature: Option<f64>,
    memory: Option<Memory>,
    interfaces: Vec<Interface>,
}

#[derive(Clone, Serialize)]
struct Core {
    id: usize,
    usage: Option<f64>,
}

#[derive(Clone, Serialize)]
struct Point {
    age: u64,
    cpu: Option<f64>,
    memory: Option<f64>,
    temperature: Option<f64>,
}

#[derive(Clone, Serialize)]
struct Memory {
    total: u64,
    used: u64,
}

#[derive(Clone, Serialize)]
struct Interface {
    name: String,
    mac: Option<String>,
    addresses: Vec<IpAddr>,
    state: String,
    received: Option<u64>,
    sent: Option<u64>,
    history: Vec<Traffic>,
}

#[derive(Clone, Serialize)]
struct Traffic {
    age: u64,
    rx: Option<u64>,
    tx: Option<u64>,
}

impl Interface {
    fn update_traffic(&mut self, previous: Self, elapsed: Duration) {
        if self.mac != previous.mac {
            return;
        }
        let seconds = elapsed.as_secs_f64();
        let rate = |current: Option<u64>, before: Option<u64>| {
            let delta = current?.checked_sub(before?)?;
            (seconds > 0.0 && seconds <= 8.0).then(|| (delta as f64 / seconds).round() as u64)
        };
        self.history = previous.history;
        self.history.retain_mut(|point| {
            point.age += seconds.round() as u64;
            point.age <= 300
        });
        self.history.push(Traffic {
            age: 0,
            rx: rate(self.received, previous.received),
            tx: rate(self.sent, previous.sent),
        });
    }
}

fn read(path: impl AsRef<Path>) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let value = text.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

fn memory(text: &str) -> Option<Memory> {
    let bytes = |key| {
        text.lines()
            .find_map(|line| line.strip_prefix(key))?
            .split_whitespace()
            .next()?
            .parse::<u64>()
            .ok()?
            .checked_mul(1024)
    };
    let total = bytes("MemTotal:")?;
    let used = total.checked_sub(bytes("MemAvailable:")?)?;
    (total > 0).then_some(Memory { total, used })
}

fn ticks(stat: &str) -> Option<(u64, u64)> {
    // Guest time is already counted in user and nice.
    let fields = stat
        .lines()
        .next()?
        .strip_prefix("cpu")?
        .split_once(' ')?
        .1
        .split_whitespace()
        .take(8)
        .map(str::parse::<u64>)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let idle = fields.get(3)? + fields.get(4)?;
    Some((fields.iter().sum(), idle))
}

fn utilization((start, idle): (u64, u64), (end, now): (u64, u64)) -> Option<f64> {
    let elapsed = end.checked_sub(start)?;
    let busy = elapsed.checked_sub(now.checked_sub(idle)?)?;
    (elapsed > 0).then_some(100.0 * busy as f64 / elapsed as f64)
}

fn directories(root: &str) -> impl Iterator<Item = std::path::PathBuf> {
    fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
}

fn temperature() -> Option<f64> {
    directories("/sys/class/thermal")
        .filter_map(|path| {
            let kind = read(path.join("type"))?.to_lowercase();
            if !["cpu", "soc", "x86_pkg_temp"]
                .iter()
                .any(|key| kind.contains(key))
            {
                return None;
            }
            let temp = read(path.join("temp"))?.parse::<i32>().ok()? as f64 / 1000.;
            (-50.0..=180.0).contains(&temp).then_some(temp)
        })
        .reduce(f64::max)
}

fn core_usage(start: &str, end: &str) -> Vec<Core> {
    let counters = |text: &str| {
        text.lines()
            .filter_map(|line| {
                let id = line
                    .split_whitespace()
                    .next()?
                    .strip_prefix("cpu")?
                    .parse::<usize>()
                    .ok()?;
                Some((id, ticks(line)?))
            })
            .collect::<BTreeMap<_, _>>()
    };
    let before = counters(start);
    counters(end)
        .into_iter()
        .map(|(id, now)| Core {
            id,
            usage: before.get(&id).and_then(|prev| utilization(*prev, now)),
        })
        .collect()
}

fn addresses(json: &[u8]) -> BTreeMap<String, Vec<IpAddr>> {
    let rows = serde_json::from_slice::<Vec<serde_json::Value>>(json).unwrap_or_default();
    rows.iter()
        .filter_map(|row| {
            let name = row["ifname"].as_str()?;
            let ips = row["addr_info"]
                .as_array()?
                .iter()
                .filter_map(|entry| entry["local"].as_str()?.parse().ok())
                .collect();
            Some((name.to_owned(), ips))
        })
        .collect()
}

fn sample() -> Host {
    let stat = read("/proc/stat").unwrap_or_default();
    let start = ticks(&stat);
    let os = read("/etc/os-release")
        .and_then(|s| {
            s.lines()
                .find_map(|line| line.strip_prefix("PRETTY_NAME="))
                .map(|name| name.trim_matches('"').to_owned())
        })
        .unwrap_or_else(|| std::env::consts::OS.into());
    let mut ips = Command::new("ip")
        .args(["-j", "address", "show"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| addresses(&out.stdout))
        .unwrap_or_default();
    let mut interfaces: Vec<_> = directories("/sys/class/net")
        .filter_map(|path| {
            let name = path.file_name()?.to_str()?.to_owned();
            if name == "lo" {
                return None;
            }
            Some(Interface {
                addresses: ips.remove(&name).unwrap_or_default(),
                mac: read(path.join("address")).filter(|mac| mac != "00:00:00:00:00:00"),
                name,
                state: read(path.join("operstate")).unwrap_or_else(|| "unknown".into()),
                received: read(path.join("statistics/rx_bytes")).and_then(|v| v.parse().ok()),
                sent: read(path.join("statistics/tx_bytes")).and_then(|v| v.parse().ok()),
                history: Vec::new(),
            })
        })
        .collect();
    interfaces.sort_by(|a, b| a.name.cmp(&b.name));
    let end = start.and_then(|_| {
        std::thread::sleep(Duration::from_millis(300));
        read("/proc/stat")
    });
    let cpu = start.and_then(|before| utilization(before, ticks(end.as_deref()?)?));
    let core_usage = core_usage(&stat, end.as_deref().unwrap_or(&stat));
    Host {
        hostname: read("/proc/sys/kernel/hostname"),
        os,
        arch: std::env::consts::ARCH,
        kernel: read("/proc/sys/kernel/osrelease"),
        uptime: read("/proc/uptime").and_then(|v| v.split('.').next()?.parse().ok()),
        cores: core_usage.len(),
        core_usage,
        history: Vec::new(),
        cpu,
        temperature: temperature(),
        memory: read("/proc/meminfo").and_then(|s| memory(&s)),
        interfaces,
    }
}

// One bounded, in-memory history shared by all viewers, even before sign-in.
static CACHE: Mutex<Option<(Instant, Host)>> = Mutex::const_new(None);

pub async fn monitor() {
    let mut interval = tokio::time::interval(Duration::from_secs(5));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        interval.tick().await;
        let _ = overview().await;
    }
}

pub(super) async fn overview() -> Result<Json<Host>, StatusCode> {
    let mut cache = CACHE.lock().await;
    if let Some((_, host)) = cache
        .as_ref()
        .filter(|(at, _)| at.elapsed() < Duration::from_secs(4))
    {
        return Ok(Json(host.clone()));
    }
    let mut host = tokio::task::spawn_blocking(sample)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let now = Instant::now();
    if let Some((at, previous)) = cache.take() {
        host.history = previous.history;
        let interval = now.duration_since(at);
        let mut links: BTreeMap<_, _> = previous
            .interfaces
            .into_iter()
            .map(|link| (link.name.clone(), link))
            .collect();
        for link in &mut host.interfaces {
            if let Some(old) = links.remove(&link.name) {
                link.update_traffic(old, interval);
            }
        }
        let elapsed = interval.as_secs_f64().round() as u64;
        host.history.retain_mut(|p| {
            p.age += elapsed;
            p.age <= 300
        });
    }
    host.history.push(Point {
        age: 0,
        cpu: host.cpu,
        temperature: host.temperature,
        memory: host
            .memory
            .as_ref()
            .map(|m| 100.0 * m.used as f64 / m.total as f64),
    });
    *cache = Some((now, host.clone()));
    Ok(Json(host))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn traffic_uses_elapsed_time_and_skips_resets_and_gaps() {
        let link = |rx, tx| Interface {
            name: "eth0".into(),
            mac: None,
            state: "up".into(),
            addresses: vec![],
            received: Some(rx),
            sent: tx,
            history: vec![],
        };
        let mut current = link(120, Some(40));
        current.update_traffic(link(10, Some(60)), Duration::from_millis(5500));
        assert_eq!(current.history[0].rx, Some(20));
        assert_eq!(current.history[0].tx, None);
        let mut next = link(120, None);
        next.update_traffic(current, Duration::from_secs(5));
        assert_eq!(next.history[0].age, 5);
        assert_eq!(next.history[1].rx, Some(0));
        assert_eq!(next.history[1].tx, None);
        let mut late = link(999, Some(100));
        late.update_traffic(next, Duration::from_secs(301));
        assert_eq!(late.history.len(), 1);
        assert_eq!(late.history[0].rx, None);
    }
    #[test]
    fn cpu_excludes_guest_and_counts_io_wait_as_idle() {
        assert_eq!(ticks("cpu  10 0 20 60 10 0 0 0 8 0"), Some((100, 70)));
        assert_eq!(utilization((100, 70), (200, 150)), Some(20.0));
        assert_eq!(utilization((100, 70), (100, 70)), None);
        assert_eq!(ticks("cpu 1"), None);
    }
    #[test]
    fn individual_cpu_samples_match_by_id() {
        let result = core_usage(
            "cpu0 1 0 0 1 0\ncpu2 1 0 0 1 0",
            "cpu1 1 0 0 1 0\ncpu2 4 0 0 2 0",
        );
        assert_eq!(result[0].usage, None);
        assert_eq!(result[1].id, 2);
        assert_eq!(result[1].usage, Some(75.0));
    }
    #[test]
    fn interface_addresses_include_both_families() {
        let ips=addresses(br#"[{"ifname":"eth0","addr_info":[{"local":"192.0.2.1"},{"local":"2001:db8::1"},{"local":"invalid"}]}]"#);
        assert_eq!(ips["eth0"].len(), 2);
        assert!(addresses(b"").is_empty());
    }
    #[test]
    fn memory_uses_available_pages() {
        let m = memory("MemTotal: 100 kB\nMemAvailable: 30 kB").unwrap();
        assert_eq!((m.total, m.used), (102400, 71680));
        assert!(memory("MemTotal: 100 kB").is_none());
    }
}
