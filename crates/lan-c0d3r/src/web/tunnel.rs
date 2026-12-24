//! `/api/tunnel`: setting the tunnel up from the web UI, and its live state.
//!
//! - `GET /api/tunnel`: the settings, the key pair to add to the subdomain,
//!   the connection's state, the self-check's result and who gets in
//!   through the tunnel.
//! - `POST /api/tunnel/discover {dashboard}`: what an intergate dashboard's
//!   `/client.json` says (its SSH endpoint, host key and domain).
//! - `POST /api/tunnel/scan {server}`: another sish server's host key, for
//!   the user to compare.
//! - `PUT /api/tunnel {…, code}`, `DELETE /api/tunnel {code}`: set up or
//!   change the tunnel, or remove it.
//! - `POST /api/tunnel/access {mode, code}`: who gets in through the tunnel:
//!   `totp`, `passkey` or `off`.
//! - `POST /api/tunnel/retry`, `POST /api/tunnel/check`.
//! - `POST /api/tunnel/key/next`, `POST /api/tunnel/key/next/try`,
//!   `DELETE /api/tunnel/key/next`: key rotation.
//! - `GET /api/tunnel/probe/{nonce}`: what the self-check requests; it
//!   counts only when it comes through the tunnel.
//! - `GET /api/tunnel/guarded-probe/{nonce}`: the same behind the sign-in,
//!   where only passkeys sign in: it must not be reached.
//!
//! Changing the settings, removing the tunnel and changing who gets in take a
//! code entered at that moment (invariant 4). For intergate, the
//! host key is always taken from `/client.json`, fetched again here, never
//! from the browser (invariant 10).

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};

use super::api::{ApiError, ApiResult, AppState};
use super::auth::Caller;
use crate::auth::{TunnelAccess, Via};
use crate::db::unix_now;
use crate::keys::fingerprint;
use crate::machines::FieldError;
use crate::ssh;
use crate::tunnel::{
    self, DiscoverError, Invalid, KeyRole, Kind, RotateError, Settings, TunnelKey, passkeys,
};

impl From<Invalid> for ApiError {
    fn from(invalid: Invalid) -> Self {
        ApiError::Invalid(FieldError {
            field: invalid.field,
            message: invalid.message,
        })
    }
}

impl From<DiscoverError> for ApiError {
    fn from(error: DiscoverError) -> Self {
        match error {
            DiscoverError::Invalid(invalid) => invalid.into(),
            DiscoverError::Unreachable(message) => ApiError::Coded {
                status: StatusCode::BAD_GATEWAY,
                code: "unreachable",
                message,
            },
            DiscoverError::NotIntergate(message) => ApiError::Coded {
                status: StatusCode::UNPROCESSABLE_ENTITY,
                code: "not_intergate",
                message,
            },
        }
    }
}

fn key_view(key: &TunnelKey) -> Value {
    json!({
        "public": key.public_line(),
        "fingerprint": key.fingerprint(),
        "created_at": key.created_at,
        "verified_at": key.verified_at,
    })
}

fn settings_view(settings: &Settings) -> Value {
    json!({
        "kind": settings.kind,
        "dashboard": settings.dashboard,
        "server": settings.server(),
        "host_key": settings.host_key,
        "domain": settings.domain,
        "subdomain": settings.subdomain,
        "url": settings.url(),
        "updated_at": settings.updated_at,
    })
}

async fn view(state: &AppState, caller: &Caller) -> ApiResult<Json<Value>> {
    // The state first: the key is marked accepted before `connected` is
    // published, so a `connected` view never shows it unaccepted.
    let status = state.tunnel.status();
    let check = state.tunnel.check();
    let key = state.db.ensure_tunnel_key().await?;
    let next = state.db.tunnel_key(KeyRole::Next).await?;
    let settings = state.db.tunnel_settings().await?;
    let (access, lapsed, ready) = match &settings {
        Some(settings) => {
            let origin = settings.url();
            (
                state.auth.tunnel_access(&origin).await?,
                state.auth.passkey_access_lapsed(&origin).await?,
                passkeys::proven(&state.db, &origin).await?,
            )
        }
        None => (TunnelAccess::Totp, false, false),
    };
    Ok(Json(json!({
        "settings": settings.as_ref().map(settings_view),
        "key": key_view(&key),
        "next_key": next.as_ref().map(key_view),
        "status": status,
        "check": check,
        "access": access,
        // `passkey` was on at another address, so it no longer applies.
        "passkey_lapsed": lapsed,
        // A passkey has signed in at this address: `passkey` can be turned on.
        "passkey_ready": ready,
        "via": caller.via,
    })))
}

/// `GET /api/tunnel`.
pub async fn get(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> ApiResult<Json<Value>> {
    view(&state, &caller).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiscoverInput {
    dashboard: String,
}

/// `POST /api/tunnel/discover`.
pub async fn discover(
    State(state): State<AppState>,
    input: Result<Json<DiscoverInput>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(input) = input?;
    let info = state.tunnel.https().client_json(&input.dashboard).await?;
    Ok(Json(json!({
        "dashboard": info.dashboard,
        "server": tunnel::settings::join_host_port(&info.server_host, info.server_port),
        "host_key": info.host_key,
        "domain": info.domain,
        "version": info.version,
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScanInput {
    server: String,
}

/// `POST /api/tunnel/scan`: the host key a sish server shows, for the user
/// to compare with the one its operator gave them.
pub async fn scan(input: Result<Json<ScanInput>, JsonRejection>) -> ApiResult<Json<Value>> {
    let Json(input) = input?;
    let (host, port) = tunnel::settings::server(&input.server)?;
    let key = ssh::scan_host_key(&host, port)
        .await
        .map_err(|error| ApiError::Coded {
            status: StatusCode::BAD_GATEWAY,
            code: "unreachable",
            message: error.to_string(),
        })?;
    Ok(Json(json!({
        "server": tunnel::settings::join_host_port(&host, port),
        "host_key": fingerprint(&key),
        "algorithm": key.algorithm().to_string(),
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveInput {
    kind: Kind,
    /// intergate.
    #[serde(default)]
    dashboard: Option<String>,
    /// sish: the SSH endpoint, its domain and the host key the user checked.
    #[serde(default)]
    server: Option<String>,
    #[serde(default)]
    domain: Option<String>,
    #[serde(default)]
    host_key: Option<String>,
    subdomain: String,
    code: String,
}

fn required<'a>(value: &'a Option<String>, field: &'static str) -> ApiResult<&'a str> {
    match value.as_deref().map(str::trim) {
        Some(value) if !value.is_empty() => Ok(value),
        _ => Err(ApiError::Invalid(FieldError {
            field,
            message: "required".into(),
        })),
    }
}

/// `PUT /api/tunnel`: sets the tunnel up, or changes it, and (re)connects.
pub async fn save(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    input: Result<Json<SaveInput>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(input) = input?;
    let subdomain = tunnel::settings::subdomain(&input.subdomain)?;
    let settings = match input.kind {
        Kind::Intergate => {
            let dashboard = required(&input.dashboard, "dashboard")?;
            // The host key comes from the dashboard, over HTTPS, now.
            let info = state.tunnel.https().client_json(dashboard).await?;
            Settings {
                kind: Kind::Intergate,
                dashboard: Some(info.dashboard),
                server_host: info.server_host,
                server_port: info.server_port,
                host_key: info.host_key,
                domain: info.domain,
                subdomain,
                updated_at: unix_now(),
            }
        }
        Kind::Sish => {
            let (server_host, server_port) =
                tunnel::settings::server(required(&input.server, "server")?)?;
            Settings {
                kind: Kind::Sish,
                dashboard: None,
                server_host,
                server_port,
                host_key: tunnel::settings::host_key_fingerprint(required(
                    &input.host_key,
                    "host_key",
                )?)?,
                domain: tunnel::settings::domain(required(&input.domain, "domain")?)?,
                subdomain,
                updated_at: unix_now(),
            }
        }
    };
    // The code last: a mistake in the form does not spend it.
    state.auth.verify_code(&input.code).await?;
    tracing::info!(
        kind = ?settings.kind,
        server = settings.server(),
        url = settings.url(),
        host_key = settings.host_key,
        "tunnel set up"
    );
    let old = state.db.tunnel_settings().await?;
    if old.is_some_and(|old| old.url() != settings.url()) {
        state.auth.leave_tunnel().await?;
    }
    state.db.save_tunnel_settings(settings).await?;
    state.tunnel.apply().await?;
    view(&state, &caller).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodeInput {
    code: String,
}

/// `DELETE /api/tunnel`: disconnects and forgets the tunnel. Its key pair
/// stays, so setting it up again needs no new key on the server.
pub async fn remove(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    input: Result<Json<CodeInput>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(input) = input?;
    state.auth.verify_code(&input.code).await?;
    state.auth.leave_tunnel().await?;
    state.db.delete_tunnel_settings().await?;
    state.tunnel.apply().await?;
    tracing::info!("tunnel removed");
    view(&state, &caller).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccessInput {
    mode: TunnelAccess,
    code: String,
}

/// `POST /api/tunnel/access`.
pub async fn set_access(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    input: Result<Json<AccessInput>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(input) = input?;
    let conflict = |message: &str| ApiError::Conflict {
        message: message.into(),
        field: None,
    };
    let Some(settings) = state.db.tunnel_settings().await? else {
        return Err(conflict("no tunnel is set up"));
    };
    let origin = settings.url();
    if input.mode == TunnelAccess::Passkey && !passkeys::proven(&state.db, &origin).await? {
        return Err(conflict(
            "sign in with a passkey at the tunnel's address first, to know that it works",
        ));
    }
    state.auth.verify_code(&input.code).await?;
    state.auth.set_tunnel_access(input.mode, &origin).await?;
    state.tunnel.check_soon();
    view(&state, &caller).await
}

/// `POST /api/tunnel/retry`: tries to connect now.
pub async fn retry(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> ApiResult<Json<Value>> {
    state.tunnel.retry().await;
    view(&state, &caller).await
}

/// `POST /api/tunnel/check`: runs the self-check now.
pub async fn check(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    if state.tunnel.settings().await.is_none() {
        return Err(ApiError::Conflict {
            message: "no tunnel is set up".into(),
            field: None,
        });
    }
    Ok(Json(json!(state.tunnel.check_now().await)))
}

/// `POST /api/tunnel/key/next`: a new key pair, to add to the subdomain
/// next to the one in use.
pub async fn create_next_key(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> ApiResult<Json<Value>> {
    state.db.create_next_tunnel_key().await?;
    view(&state, &caller).await
}

/// `POST /api/tunnel/key/next/try`: reconnects with the new key; if the
/// server takes it, it replaces the old one, which the user can then remove
/// from the server.
pub async fn try_next_key(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> ApiResult<Json<Value>> {
    match state.tunnel.try_next_key().await {
        Ok(()) => view(&state, &caller).await,
        Err(RotateError::Db(error)) => {
            tracing::error!(%error, "database error");
            Err(ApiError::Internal)
        }
        Err(error) => {
            let code = match &error {
                RotateError::NoNextKey => "no_next_key",
                RotateError::NotSetUp => "not_set_up",
                RotateError::Refused(tunnel::State::KeyRefused) => "key_refused",
                RotateError::Refused(_) => "not_connected",
                RotateError::Db(_) => unreachable!(),
            };
            Err(ApiError::Coded {
                status: StatusCode::CONFLICT,
                code,
                message: error.to_string(),
            })
        }
    }
}

/// `DELETE /api/tunnel/key/next`.
pub async fn discard_next_key(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> ApiResult<Json<Value>> {
    state.db.discard_next_tunnel_key().await?;
    view(&state, &caller).await
}

/// `GET /api/tunnel/probe/{nonce}`: the self-check's request. 204 when it is
/// one, and it came through the tunnel; 404 otherwise.
pub async fn probe(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(nonce): Path<String>,
) -> Response {
    if caller.via == Via::Tunnel && state.tunnel.probe_arrived(&nonce) {
        StatusCode::NO_CONTENT.into_response()
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}
