//! Passkeys that sign in over the tunnel (M15; STACK.md, security invariants
//! 4 and 5). They work at the tunnel's public address only.
//!
//! - `POST /api/auth/passkey/options`, `POST /api/auth/passkey/sign-in
//!   {device, credential}`: open to everyone, through the tunnel only. The
//!   first gives the challenge and ties it to this browser with a cookie.
//! - `POST /api/auth/dbsc/register`, `POST /api/auth/dbsc/refresh`: the
//!   browser's own requests, where it has device-bound sessions (DBSC). The
//!   first binds the session to a key the device cannot give away; the second
//!   renews its cookie for a proof signed with that key.
//! - `GET /api/tunnel/passkeys`: the ones of the tunnel's address.
//! - `POST /api/tunnel/passkeys/register {code}`, `.../register/finish {name,
//!   credential}`: from a signed-in device, through the tunnel.
//! - `POST /api/tunnel/passkeys/{id}/remove {code}`: from the LAN too, for a
//!   phone that was lost. Whoever signed in with it is signed out. While only
//!   passkeys sign in, not the last one that has worked.

use std::sync::Arc;

use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{DefaultBodyLimit, Extension, Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{AppendHeaders, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use passgate::{CredentialStore, DbscInstructions, DbscRefreshOutcome, SessionStore};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Mutex;
use webauthn_rs::prelude::{PublicKeyCredential, RegisterPublicKeyCredential};

use super::api::{ApiError, ApiResult, AppState};
use super::auth::{Caller, CodeInput, clear_cookie, cookie, set_cookie};
use super::passkeys::account_label;
use crate::auth::{AuthError, COOKIE, TunnelAccess, UNBOUND_MINUTES, device_name};
use crate::machines::FieldError;
use crate::tunnel::passkeys::{self, MAX_PASSKEYS, OWNER};

/// Ties a sign-in to the browser that asked for its challenge.
const CEREMONY_COOKIE: &str = "__Host-lan-c0d3r-passkey";
/// As long as passgate keeps a ceremony.
const CEREMONY_LIFETIME: i64 = 5 * 60;
/// DBSC's headers.
const REGISTRATION: &str = "secure-session-registration";
const CHALLENGE: &str = "secure-session-challenge";
const PROOF: &str = "secure-session-response";
/// A credential is a few kilobytes; strangers can send these.
const MAX_BODY: usize = 64 * 1024;

/// The registration waiting for its passkey: one at a time. passgate checks
/// its age, and lets it be used once.
#[derive(Default)]
pub struct Registration(Mutex<Option<Registering>>);

struct Registering {
    device: i64,
    origin: Arc<str>,
    ceremony: String,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/auth/passkey/options", post(options))
        .route("/auth/passkey/sign-in", post(sign_in))
        .route("/auth/dbsc/register", post(bind))
        .route("/auth/dbsc/refresh", post(renew))
        .route("/tunnel/passkeys", get(list))
        .route("/tunnel/passkeys/session", post(set_session))
        .route("/tunnel/passkeys/register", post(register))
        .route("/tunnel/passkeys/register/finish", post(finish_register))
        .route("/tunnel/passkeys/{id}/remove", post(remove))
        .layer(DefaultBodyLimit::max(MAX_BODY))
}

/// Every refused passkey gets the same answer, whatever was wrong with it.
fn failed(error: passgate::AuthError) -> ApiError {
    if let passgate::AuthError::Store(_) = error {
        return AuthError::from(error).into();
    }
    tracing::warn!(%error, "tunnel passkey refused");
    refused()
}

fn refused() -> ApiError {
    ApiError::Coded {
        status: StatusCode::FORBIDDEN,
        code: "passkey",
        message: "the passkey was not accepted, or it took too long: try again".into(),
    }
}

/// The tunnel's origin, for what only works through it.
fn through_tunnel(caller: &Caller) -> ApiResult<Arc<str>> {
    caller.origin.clone().ok_or_else(|| ApiError::Coded {
        status: StatusCode::CONFLICT,
        code: "not_through_tunnel",
        message: "these passkeys only work at the tunnel's address: open that page".into(),
    })
}

async fn options(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> ApiResult<Response> {
    let origin = through_tunnel(&caller)?;
    if passkeys::list(&state.db, &origin)
        .await
        .map_err(failed)?
        .is_empty()
    {
        return Err(ApiError::NotFound);
    }
    let passkeys = state.tunnel_passkeys.at(&origin).await.map_err(failed)?;
    let (options, ceremony) = passkeys.begin_passkey_login().await.map_err(failed)?;
    Ok((
        [(
            header::SET_COOKIE,
            set_cookie(CEREMONY_COOKIE, &ceremony, CEREMONY_LIFETIME),
        )],
        Json(options),
    )
        .into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SignInInput {
    /// What to call this browser in the device list.
    device: String,
    credential: PublicKeyCredential,
}

async fn sign_in(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    input: Result<Json<SignInInput>, JsonRejection>,
) -> ApiResult<Response> {
    let Json(input) = input?;
    let origin = through_tunnel(&caller)?;
    if !state.auth.is_set_up().await? {
        return Err(AuthError::NotSetUp.into());
    }
    let name = device_name(&input.device)?;
    let ceremony = cookie(&headers, CEREMONY_COOKIE).ok_or_else(refused)?;
    let passkeys = state.tunnel_passkeys.at(&origin).await.map_err(failed)?;
    let (started, passkey) =
        passkeys::sign_in(&state.db, &passkeys, &origin, ceremony, &input.credential)
            .await
            .map_err(failed)?;
    let session = &started.session;
    let device = match state
        .auth
        .add_passkey_device(&name, &session.id, passkey)
        .await
    {
        Ok(device) => device,
        Err(error) => {
            // Such as a passkey removed at this very moment.
            state
                .db
                .passgate()
                .delete_session(&session.id)
                .await
                .map_err(failed)?;
            return Err(error.into());
        }
    };
    // A browser that was signed in already keeps one device, not two.
    if let Some(old) = &caller.device {
        state.auth.revoke(old.id).await?;
    }
    // Now, and not with its next request: that one may cross the browser's
    // binding, and its old cookie would replace the new one.
    let ends = state.auth.keep_unbound(session).await?;
    let lifetime = ends.unwrap_or(session.expires_at) - state.auth.now();
    // Browsers without device-bound sessions ignore it.
    let bind = started
        .dbsc_registration_header
        .map(|value| [(REGISTRATION, value)]);
    Ok((
        AppendHeaders([
            (
                header::SET_COOKIE,
                set_cookie(passkeys::COOKIE, &started.cookie_token, lifetime),
            ),
            (header::SET_COOKIE, clear_cookie(CEREMONY_COOKIE)),
            (header::SET_COOKIE, clear_cookie(COOKIE)),
        ]),
        bind,
        Json(json!({ "device": device })),
    )
        .into_response())
}

/// The session's cookie, and what the browser must know to renew it.
fn bound(state: &AppState, token: &str, expires_at: i64, mut told: DbscInstructions) -> Response {
    // passgate 0.3 always says `Lax`; browsers want the cookie's own.
    for cookie in told.credentials.iter_mut().flatten() {
        cookie.attributes = "HttpOnly; Secure; SameSite=Strict; Path=/".into();
    }
    let lifetime = expires_at - state.auth.now();
    (
        [(
            header::SET_COOKIE,
            set_cookie(passkeys::COOKIE, token, lifetime),
        )],
        Json(told),
    )
        .into_response()
}

/// Tells the browser that the session is over.
fn unbound() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [(header::SET_COOKIE, clear_cookie(passkeys::COOKIE))],
        Json(DbscInstructions::terminate()),
    )
        .into_response()
}

fn text<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name)?.to_str().ok()
}

async fn bind(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let origin = through_tunnel(&caller)?;
    let (Some(_), Some(token)) = (&caller.device, cookie(&headers, passkeys::COOKIE)) else {
        return Ok(unbound());
    };
    let proof = text(&headers, PROOF).unwrap_or_default();
    let passkeys = state.tunnel_passkeys.at(&origin).await.map_err(failed)?;
    match passkeys.dbsc_register(token, proof).await {
        Ok((token, session, told)) => {
            tracing::info!("tunnel session bound to its device");
            Ok(bound(&state, &token, session.expires_at, told))
        }
        Err(error @ passgate::AuthError::Store(_)) => Err(failed(error)),
        Err(error) => {
            // passgate has ended the session.
            tracing::warn!(%error, "tunnel session not bound to its device: ended");
            Ok(unbound())
        }
    }
}

async fn renew(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let origin = through_tunnel(&caller)?;
    let id = text(&headers, "sec-secure-session-id").unwrap_or_default();
    let passkeys = state.tunnel_passkeys.at(&origin).await.map_err(failed)?;
    let outcome = passkeys
        .dbsc_refresh(id, text(&headers, PROOF))
        .await
        .map_err(failed)?;
    match outcome {
        DbscRefreshOutcome::Challenge { header_value } => {
            Ok((StatusCode::FORBIDDEN, [(CHALLENGE, header_value)]).into_response())
        }
        DbscRefreshOutcome::Refreshed {
            cookie_token,
            session,
            instructions,
        } => {
            // Only the pair signs in: without its device, it is over.
            if state.auth.passkey_device(&session.id).await?.is_none() {
                state
                    .db
                    .passgate()
                    .delete_session(&session.id)
                    .await
                    .map_err(failed)?;
                return Ok(unbound());
            }
            Ok(bound(
                &state,
                &cookie_token,
                session.expires_at,
                instructions,
            ))
        }
        DbscRefreshOutcome::Terminated { .. } => Ok(unbound()),
    }
}

fn view(passkey: &passgate::PasskeyRecord) -> Value {
    json!({
        "id": passkey.id,
        "name": passkey.name,
        "created_at": passkey.created_at,
        // Null until it signs in for the first time.
        "last_used_at": passkeys::signed_in(passkey).then_some(passkey.last_used_at),
    })
}

async fn list(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> ApiResult<Json<Value>> {
    caller.device()?;
    let origin = state.db.tunnel_settings().await?.map(|tunnel| tunnel.url());
    let passkeys = match &origin {
        Some(origin) => passkeys::list(&state.db, origin).await.map_err(failed)?,
        None => Vec::new(),
    };
    Ok(Json(json!({
        "origin": origin,
        "passkeys": passkeys.iter().map(view).collect::<Vec<_>>(),
        // Only a page at that address can register one.
        "can_register": caller.origin.is_some(),
        // How long a session lasts unused where the browser cannot bind it.
        "unbound_minutes": state.auth.unbound_minutes().await?,
        "unbound_choices": UNBOUND_MINUTES,
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SessionInput {
    minutes: i64,
    code: String,
}

/// `POST /api/tunnel/passkeys/session`: how long sessions that are not bound
/// to their device last unused.
async fn set_session(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    input: Result<Json<SessionInput>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(input) = input?;
    caller.device()?;
    if !UNBOUND_MINUTES.contains(&input.minutes) {
        return Err(ApiError::Invalid(FieldError {
            field: "minutes",
            message: "not one of the choices".into(),
        }));
    }
    state.auth.verify_code(&input.code).await?;
    state.auth.set_unbound_minutes(input.minutes).await?;
    list(State(state), Extension(caller)).await
}

async fn register(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    input: Result<Json<CodeInput>, JsonRejection>,
) -> ApiResult<Response> {
    let Json(input) = input?;
    let device = caller.device()?.id;
    let origin = through_tunnel(&caller)?;
    state.auth.verify_code(&input.code).await?;
    if passkeys::list(&state.db, &origin)
        .await
        .map_err(failed)?
        .len()
        >= MAX_PASSKEYS
    {
        return Err(ApiError::Conflict {
            message: format!("there are {MAX_PASSKEYS} passkeys already: remove one first"),
            field: None,
        });
    }
    let passkeys = state.tunnel_passkeys.at(&origin).await.map_err(failed)?;
    // The host terminal's passkey has the same address: the name tells them
    // apart in the browser's list.
    let label = format!("{} (tunnel)", account_label(&crate::net::hostname()));
    let owner = passkeys::owner(&label);
    let (mut options, ceremony) = passkeys
        .begin_passkey_register(&owner)
        .await
        .map_err(failed)?;
    passkeys::discoverable(&mut options);
    *state.registration.0.lock().await = Some(Registering {
        device,
        origin,
        ceremony,
    });
    Ok(Json(options).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RegisterInput {
    name: String,
    credential: RegisterPublicKeyCredential,
}

async fn finish_register(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    input: Result<Json<RegisterInput>, JsonRejection>,
) -> ApiResult<Response> {
    let Json(input) = input?;
    let device = caller.device()?.id;
    let origin = through_tunnel(&caller)?;
    let name = device_name(&input.name)?;
    let ceremony = {
        let mut slot = state.registration.0.lock().await;
        // Another device's stays for that device.
        match slot.take_if(|waiting| waiting.device == device && waiting.origin == origin) {
            Some(waiting) => waiting.ceremony,
            None => return Err(refused()),
        }
    };
    let passkeys = state.tunnel_passkeys.at(&origin).await.map_err(failed)?;
    let passkey = passkeys::register(
        &state.db,
        &passkeys,
        &origin,
        &ceremony,
        &name,
        &input.credential,
    )
    .await
    .map_err(failed)?;
    tracing::info!(device, passkey = passkey.id, "tunnel passkey registered");
    Ok((StatusCode::CREATED, Json(view(&passkey))).into_response())
}

async fn remove(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    id: Result<Path<i64>, PathRejection>,
    input: Result<Json<CodeInput>, JsonRejection>,
) -> ApiResult<StatusCode> {
    let Path(id) = id?;
    let Json(input) = input?;
    let device = caller.device()?.id;
    if let Some(settings) = state.db.tunnel_settings().await? {
        let origin = settings.url();
        let known = passkeys::list(&state.db, &origin).await.map_err(failed)?;
        let others = || {
            known
                .iter()
                .any(|passkey| passkey.id != id && passkeys::signed_in(passkey))
        };
        if state.auth.tunnel_access(&origin).await? == TunnelAccess::Passkey && !others() {
            return Err(ApiError::Conflict {
                message: "nothing else that has worked signs in through the tunnel: \
                          let codes in again first, or use another passkey once"
                    .into(),
                field: None,
            });
        }
    }
    state.auth.verify_code(&input.code).await?;
    // First what signs in with it, which is what makes it work.
    if !state.auth.forget_passkey(id).await? {
        return Err(ApiError::NotFound);
    }
    match state.db.passgate().delete_passkey(OWNER, id).await {
        Ok(()) | Err(passgate::AuthError::NotFound) => {}
        Err(error) => return Err(failed(error)),
    }
    tracing::info!(device, passkey = id, "tunnel passkey removed");
    Ok(StatusCode::NO_CONTENT)
}
