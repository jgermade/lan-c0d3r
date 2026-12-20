//! Release discovery is unprivileged. The independent systemd service
//! accepts only a version and verifies the signed archive itself.
use super::api::{ApiError, ApiResult, AppState};
use super::auth::Caller;
use crate::db::unix_now;
use axum::{
    Extension, Json,
    extract::{State, rejection::JsonRejection},
    http::StatusCode,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{os::unix::fs::FileTypeExt, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::Mutex,
};

const SOCKET: &str = "/run/lan-c0d3r-update.sock";
const PREFS: &str = "update_settings";
const INTERVAL: i64 = 6 * 3600;

#[derive(Default, Serialize, Deserialize, Clone, Copy)]
#[serde(deny_unknown_fields)]
pub(super) struct Preferences {
    automatic: bool,
    prerelease: bool,
}

#[derive(Default)]
pub(super) struct Cache {
    last: Mutex<Last>,
    checking: Mutex<()>,
}
#[derive(Default)]
struct Last {
    attempt: i64,
    error: Option<String>,
    release: Option<Release>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
}
#[derive(Deserialize)]
struct Entry {
    tag_name: String,
    prerelease: bool,
    draft: bool,
    body: Option<String>,
    assets: Vec<Asset>,
}
#[derive(Serialize)]
struct Release {
    version: String,
    prerelease: bool,
    notes: String,
    available: bool,
    signed_assets: bool,
}

pub(crate) fn version(s: &str) -> Option<[u32; 3]> {
    let parts: [&str; 3] = s.split('.').collect::<Vec<_>>().try_into().ok()?;
    if parts
        .iter()
        .any(|p| !p.bytes().all(|b| b.is_ascii_digit()) || (p.len() > 1 && p.starts_with('0')))
    {
        return None;
    }
    Some([
        parts[0].parse().ok()?,
        parts[1].parse().ok()?,
        parts[2].parse().ok()?,
    ])
}

fn select(entries: Vec<Entry>, preview: bool) -> Option<Release> {
    let (number, item) = entries
        .into_iter()
        .filter(|e| !e.draft && (preview || !e.prerelease))
        .filter_map(|e| Some((version(e.tag_name.strip_prefix('v')?)?, e)))
        .max_by_key(|(n, _)| *n)?;
    let target = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        "arm" => "arm32",
        _ => "unsupported",
    };
    let archive = format!("lan-c0d3r-linux-{target}.tar.gz");
    let signed_assets = [&archive[..], "SHA256SUMS", "SHA256SUMS.sigstore.json"]
        .iter()
        .all(|name| item.assets.iter().any(|a| a.name == *name));
    Some(Release {
        version: item.tag_name[1..].into(),
        prerelease: item.prerelease,
        notes: item.body.unwrap_or_default().chars().take(8000).collect(),
        available: number > version(crate::VERSION)?,
        signed_assets,
    })
}

async fn fetch(preview: bool) -> Result<Release, String> {
    let endpoint = if preview { "?per_page=20" } else { "/latest" };
    let mut response = crate::tunnel::Https::new()
        .client
        .get(format!(
            "https://api.github.com/repos/jgermade/lan-c0d3r/releases{endpoint}"
        ))
        .send()
        .await
        .map_err(|_| "Could not reach GitHub.")?;
    if !response.status().is_success() {
        return Err(format!(
            "GitHub returned {}. Try again later.",
            response.status()
        ));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Incomplete release information.")?
    {
        if bytes.len() + chunk.len() > 2 << 20 {
            return Err("Release information is too large.".into());
        }
        bytes.extend(chunk);
    }
    let entries = if preview {
        serde_json::from_slice(&bytes)
    } else {
        serde_json::from_slice(&bytes).map(|e| vec![e])
    };
    select(
        entries.map_err(|_| "Invalid release information.")?,
        preview,
    )
    .ok_or("No matching release found.".into())
}

async fn preferences(state: &AppState) -> ApiResult<Preferences> {
    match state.db.setting(PREFS).await? {
        None => Ok(Preferences::default()),
        Some(s) => serde_json::from_str(&s).map_err(|_| ApiError::Internal),
    }
}

async fn refresh(state: &AppState, scheduled: bool) -> ApiResult<()> {
    let _guard = state.updates.checking.lock().await;
    let prefs = preferences(state).await?;
    if (scheduled && !prefs.automatic)
        || unix_now() - state.updates.last.lock().await.attempt
            < if scheduled { INTERVAL } else { 60 }
    {
        return Ok(());
    }
    let result = fetch(prefs.prerelease).await;
    *state.updates.last.lock().await = Last {
        attempt: unix_now(),
        error: result.as_ref().err().cloned(),
        release: result.ok(),
    };
    Ok(())
}

pub async fn monitor(state: AppState) {
    loop {
        let _ = refresh(&state, true).await;
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
}

async fn ready() -> bool {
    tokio::fs::symlink_metadata(SOCKET)
        .await
        .is_ok_and(|m| m.file_type().is_socket())
}

async fn job() -> Option<Value> {
    let path = "/run/lan-c0d3r-update.status";
    let age = tokio::fs::metadata(path)
        .await
        .ok()?
        .modified()
        .ok()?
        .elapsed()
        .ok()?;
    let data = tokio::fs::read_to_string(path).await.ok()?;
    let (target, phase) = data.trim().split_once(' ')?;
    version(target)?;
    let running = matches!(
        phase,
        "downloading" | "verifying" | "installing" | "restarting"
    );
    let phase = if running && age.as_secs() > 600 {
        "interrupted"
    } else {
        phase
    };
    Some(json!({"target":target,"phase":phase,"busy":running && phase!="interrupted"}))
}

pub(super) async fn status(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let prefs = preferences(&state).await?;
    let ready = ready().await;
    let job = job().await;
    let last = state.updates.last.lock().await;
    Ok(Json(
        json!({"current":crate::VERSION,"settings":prefs,"ready":ready,"job":job,
        "checked":last.attempt,"error":last.error,"release":last.release}),
    ))
}

pub(super) async fn save(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    input: Result<Json<Preferences>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    caller.device()?;
    let Json(prefs) = input?;
    {
        let _guard = state.updates.checking.lock().await;
        let old = preferences(&state).await?;
        state
            .db
            .set_setting(PREFS, json!(prefs).to_string())
            .await?;
        if prefs.prerelease != old.prerelease {
            *state.updates.last.lock().await = Last::default();
        }
    }
    status(State(state)).await
}

pub(super) async fn check(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> ApiResult<Json<Value>> {
    caller.device()?;
    refresh(&state, false).await?;
    status(State(state)).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Install {
    version: String,
    code: String,
}

async fn request(version: &str) -> std::io::Result<bool> {
    let mut stream = tokio::net::UnixStream::connect(SOCKET).await?;
    stream.write_all(version.as_bytes()).await?;
    stream.shutdown().await?;
    let mut ack = [0; 3];
    stream.read_exact(&mut ack).await?;
    Ok(&ack == b"OK\n")
}

pub(super) async fn install(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    input: Result<Json<Install>, JsonRejection>,
) -> ApiResult<StatusCode> {
    caller.device()?;
    let Json(input) = input?;
    let _guard = state.updates.checking.lock().await;
    let allowed = state
        .updates
        .last
        .lock()
        .await
        .release
        .as_ref()
        .is_some_and(|r| r.available && r.signed_assets && r.version == input.version);
    if !allowed || !ready().await || job().await.is_some_and(|j| j["busy"] == true) {
        return Err(ApiError::Conflict {
            message: "Update unavailable or in progress. Check again.".into(),
            field: None,
        });
    }
    state.auth.verify_code(&input.code).await?;
    if !matches!(
        tokio::time::timeout(Duration::from_secs(8), request(&input.version)).await,
        Ok(Ok(true))
    ) {
        return Err(ApiError::BadGateway(
            "Updater did not confirm the request. Check its status.".into(),
        ));
    }
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_canonical_releases() {
        for bad in [
            "v1.2.3",
            "1.2.3/../",
            "0.1.1\n",
            "1.02.3",
            "1.2",
            "1.2.+3",
            "1.2.3.4",
        ] {
            assert_eq!(version(bad), None);
        }
        assert!(version("1.10.0") > version("1.9.9"));
    }
    #[test]
    fn filters_and_requires_signed_assets() {
        let entries = || {
            [
                ("v1.9.9", false, false),
                ("v1.10.0", true, false),
                ("v2.0.0", false, true),
                ("bad", false, false),
            ]
            .map(|(tag, prerelease, draft)| Entry {
                tag_name: tag.into(),
                prerelease,
                draft,
                body: None,
                assets: vec![],
            })
            .into_iter()
            .collect()
        };
        let stable = select(entries(), false).unwrap();
        assert_eq!(stable.version, "1.9.9");
        assert!(!stable.signed_assets);
        let mut packaged: Vec<Entry> = entries();
        packaged[0].assets = [
            "SHA256SUMS",
            "SHA256SUMS.sigstore.json",
            "lan-c0d3r-linux-arm32.tar.gz",
            "lan-c0d3r-linux-arm64.tar.gz",
            "lan-c0d3r-linux-amd64.tar.gz",
        ]
        .into_iter()
        .map(|name| Asset { name: name.into() })
        .collect();
        assert!(select(packaged, false).unwrap().signed_assets);
        assert_eq!(select(entries(), true).unwrap().version, "1.10.0");
    }
}
