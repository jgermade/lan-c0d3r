//! Read-only Linux host metrics. Missing files leave individual readings unavailable.
use axum::{Json, http::StatusCode};
use serde::Serialize;
use std::{
    fs,
    path::Path,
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
    cpu: Option<f64>,
    temperature: Option<f64>,
    memory: Option<Memory>,
    interfaces: Vec<Interface>,
}

#[derive(Clone, Serialize)]
struct Memory {
    total: u64,
    used: u64,
}

#[derive(Clone, Serialize)]
struct Interface {
    name: String,
    state: String,
    received: Option<u64>,
    sent: Option<u64>,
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
        .strip_prefix("cpu ")?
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
    (elapsed > 0).then(|| 100.0 * busy as f64 / elapsed as f64)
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
    let mut interfaces: Vec<_> = directories("/sys/class/net")
        .filter_map(|path| {
            let name = path.file_name()?.to_str()?.to_owned();
            if name == "lo" {
                return None;
            }
            Some(Interface {
                name,
                state: read(path.join("operstate")).unwrap_or_else(|| "unknown".into()),
                received: read(path.join("statistics/rx_bytes")).and_then(|v| v.parse().ok()),
                sent: read(path.join("statistics/tx_bytes")).and_then(|v| v.parse().ok()),
            })
        })
        .collect();
    interfaces.sort_by(|a, b| a.name.cmp(&b.name));
    let cpu = start.and_then(|before| {
        std::thread::sleep(Duration::from_millis(300));
        utilization(before, ticks(&read("/proc/stat")?)?)
    });
    Host {
        hostname: read("/proc/sys/kernel/hostname"),
        os,
        arch: std::env::consts::ARCH,
        kernel: read("/proc/sys/kernel/osrelease"),
        uptime: read("/proc/uptime").and_then(|v| v.split('.').next()?.parse().ok()),
        cores: stat
            .lines()
            .filter(|l| {
                l.strip_prefix("cpu")
                    .is_some_and(|s| s.starts_with(|c: char| c.is_ascii_digit()))
            })
            .count(),
        cpu,
        temperature: temperature(),
        memory: read("/proc/meminfo").and_then(|s| memory(&s)),
        interfaces,
    }
}

// Share one sample across concurrent viewers without a permanent background task.
static CACHE: Mutex<Option<(Instant, Host)>> = Mutex::const_new(None);

pub(super) async fn overview() -> Result<Json<Host>, StatusCode> {
    let mut cache = CACHE.lock().await;
    if let Some((_, host)) = cache
        .as_ref()
        .filter(|(at, _)| at.elapsed() < Duration::from_secs(2))
    {
        return Ok(Json(host.clone()));
    }
    let host = tokio::task::spawn_blocking(sample)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    *cache = Some((Instant::now(), host.clone()));
    Ok(Json(host))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cpu_excludes_guest_and_counts_io_wait_as_idle() {
        assert_eq!(ticks("cpu  10 0 20 60 10 0 0 0 8 0"), Some((100, 70)));
        assert_eq!(utilization((100, 70), (200, 150)), Some(20.0));
        assert_eq!(utilization((100, 70), (100, 70)), None);
        assert_eq!(ticks("cpu 1"), None);
    }
    #[test]
    fn memory_uses_available_pages() {
        let m = memory("MemTotal: 100 kB\nMemAvailable: 30 kB").unwrap();
        assert_eq!((m.total, m.used), (102400, 71680));
        assert!(memory("MemTotal: 100 kB").is_none());
    }
}
