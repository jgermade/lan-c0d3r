//! Signing in (STACK.md, security invariants 2 to 5).
//!
//! `/api/auth` and what is under it are open to everyone: the state, setup,
//! sign-in and sign-out. Every other API request and WebSocket upgrade needs
//! a device cookie wherever TOTP applies (`middleware`); static assets do not.
//!
//! - `GET /api/auth`: the state (`setup`, `sign_in`, `signed_in` or `open`),
//!   the server's time, and the lockout if there is one.
//! - `POST /api/auth/setup/claim {token}`: spends the setup link's token.
//!   This browser gets a setup cookie and a secret to enroll.
//! - `GET /api/auth/setup`, `GET /api/auth/setup/qr.svg`: that secret.
//! - `POST /api/auth/setup/confirm {code, device}`: a code from it ends
//!   setup, and this browser becomes the first device.
//! - `POST /api/auth/sign-in {code, device}`, `POST /api/auth/sign-out`.
//! - `GET /api/devices`; `POST /api/devices/{id}/revoke {code}`.
//! - `POST /api/totp/replace {code}`, `GET /api/totp/replace`,
//!   `GET /api/totp/replace/qr.svg`, `POST /api/totp/replace/confirm {code}`:
//!   a new authenticator secret, which replaces the old one once a code from
//!   it is entered.
//!
//! Over the tunnel, a passkey signs in too (`web::tunnel_passkeys`): its
//! session's cookie names a device just as well.
//!
//! Sensitive changes take a code entered at that moment (invariant 4).

use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{ConnectInfo, DefaultBodyLimit, Extension, Path, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{AppendHeaders, IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};

use super::api::{ApiError, ApiResult, AppState};
use super::static_files::CACHE_NONE;
use crate::auth::{
    Auth, AuthError, COOKIE, COOKIE_MAX_AGE, Device, Enrollment, PENDING_LIFETIME, SETUP_COOKIE,
    TunnelAccess, Via,
};
use crate::machines::FieldError;
use crate::totp;
use crate::tunnel::passkeys;
use crate::tunnel::visitors::{SignedIn, Strangers};

/// Who is asking: put on every API request by `middleware`.
#[derive(Clone, Debug)]
pub struct Caller {
    pub via: Via,
    /// The device its cookie names, if any.
    pub device: Option<Device>,
    /// The tunnel's public origin, if it came through the tunnel.
    pub origin: Option<Arc<str>>,
    /// Only a passkey signs in here, not a code.
    pub passkey_only: bool,
}

impl Caller {
    pub(super) fn device(&self) -> ApiResult<&Device> {
        self.device.as_ref().ok_or_else(signed_out)
    }

    /// Whether they would still be let in, for what stays open.
    pub(super) async fn still_in(&self, auth: &Auth) -> Result<bool, AuthError> {
        let Some(device) = &self.device else {
            return Ok(!auth.device_required(self.via).await && auth.is_set_up().await?);
        };
        if let Some(origin) = &self.origin
            && !device.passkey
            && auth.tunnel_access(origin).await? == TunnelAccess::Passkey
        {
            return Ok(false);
        }
        auth.is_device(device.id).await
    }
}

/// What a stranger can send in a request: a passkey's answer fits.
const MAX_STRANGER_BODY: usize = 64 * 1024;

/// What `middleware` needs: the listener it guards.
#[derive(Clone)]
pub struct Gate {
    pub auth: Auth,
    pub via: Via,
    /// The tunnel's public origin, on the tunnel.
    pub origin: Option<Arc<str>>,
    pub passkeys: passkeys::Gate,
    /// What those who are not signed in can take up of the tunnel.
    pub strangers: Strangers,
}

impl Gate {
    /// The device a request's passkey session names (the tunnel only), and
    /// the session's cookie again if it now lasts longer.
    async fn passkey_device(
        &self,
        headers: &HeaderMap,
    ) -> Result<Option<(Device, Option<HeaderValue>)>, AuthError> {
        let (Some(origin), Some(token)) = (&self.origin, cookie(headers, passkeys::COOKIE)) else {
            return Ok(None);
        };
        let session = match self
            .passkeys
            .at(origin)
            .await?
            .authenticate_cookie(token)
            .await
        {
            Ok((session, _)) => session,
            Err(passgate::AuthError::Unauthenticated) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let Some(device) = self.auth.passkey_device(&session.id).await? else {
            return Ok(None);
        };
        let ends = self.auth.keep_unbound(&session).await?;
        let renewed = ends
            .or(session.cookie_extended.then_some(session.expires_at))
            .map(|ends| set_cookie(passkeys::COOKIE, token, ends - self.auth.now()));
        Ok(Some((device, renewed)))
    }
}

fn is_public(path: &str) -> bool {
    path == "/api/health"
        // Only the issuer metadata and public verification key; never JWT minting.
        || path == "/api/integrations/forgejo/.well-known/openid-configuration"
        || path == "/api/integrations/forgejo/.well-known/jwks.json"
        || path == "/api/auth"
        || path.starts_with("/api/auth/")
        // The tunnel self-check: it must get through without a cookie, and
        // answers only its own pending request (web/tunnel.rs).
        || path.starts_with("/api/tunnel/probe/")
}

/// Names the caller of every API request and refuses those that need a
/// device and have none.
pub async fn middleware(State(gate): State<Gate>, mut request: Request, next: Next) -> Response {
    let connection = request
        .extensions()
        .get::<ConnectInfo<SignedIn>>()
        .map(|ConnectInfo(signed_in)| signed_in.clone())
        .unwrap_or_default();
    // Connections are reused, by anyone: each request says it again.
    connection.ask();
    let path = request.uri().path();
    if !(path == "/api" || path.starts_with("/api/")) {
        connection.set(false);
        return next.run(request).await;
    }
    let public = is_public(path);
    // Refusals come before the API's own `no-store` layer.
    let refuse = |error: ApiError| {
        let mut response = error.into_response();
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static(CACHE_NONE));
        response
    };
    let (mut device, renewed) = match gate.passkey_device(request.headers()).await {
        Ok(found) => found.map_or((None, None), |(device, renewed)| (Some(device), renewed)),
        Err(error) => return refuse(error.into()),
    };
    // Where only passkeys sign in, a device that did with a code is no one.
    let passkey_only = match &gate.origin {
        Some(origin) => match gate.auth.tunnel_access(origin).await {
            Ok(access) => access == TunnelAccess::Passkey,
            Err(error) => return refuse(error.into()),
        },
        None => false,
    };
    if device.is_none()
        && !passkey_only
        && let Some(value) = cookie(request.headers(), COOKIE)
    {
        device = match gate.auth.device(value).await {
            Ok(device) => device,
            Err(error) => return refuse(error.into()),
        };
    }
    let required = gate.auth.device_required(gate.via).await;
    let stranger = device.is_none() && required;
    connection.set(!stranger);
    if device.is_none() && !public {
        // Before set-up, only the setup page, wherever TOTP applies or not
        // (invariant 2). After it, a device wherever TOTP applies.
        match gate.auth.is_set_up().await {
            Ok(true) if !required => {}
            Ok(true) => return refuse(signed_out()),
            Ok(false) => return refuse(AuthError::NotSetUp.into()),
            Err(error) => return refuse(error.into()),
        }
    }
    request.extensions_mut().insert(Caller {
        via: gate.via,
        device,
        origin: gate.origin,
        passkey_only,
    });
    let mut response = if stranger && gate.via == Via::Tunnel {
        DefaultBodyLimit::max(MAX_STRANGER_BODY).apply(&mut request);
        match gate.strangers.run(next.run(request)).await {
            Some(response) => response,
            None => return refuse(busy()),
        }
    } else {
        next.run(request).await
    };
    // Unless the handler signed this browser in or out.
    if let Some(renewed) = renewed
        && !response.headers().contains_key(header::SET_COOKIE)
    {
        response.headers_mut().append(header::SET_COOKIE, renewed);
    }
    response
}

fn busy() -> ApiError {
    ApiError::Coded {
        status: StatusCode::SERVICE_UNAVAILABLE,
        code: "busy",
        message: "too many requests, or this one took too long: try again".into(),
    }
}

fn signed_out() -> ApiError {
    ApiError::Coded {
        status: StatusCode::UNAUTHORIZED,
        code: "signed_out",
        message: "sign in first".into(),
    }
}

impl From<AuthError> for ApiError {
    fn from(error: AuthError) -> Self {
        let message = error.to_string();
        let coded = |status, code| ApiError::Coded {
            status,
            code,
            message: message.clone(),
        };
        match error {
            AuthError::Db(error) => {
                tracing::error!(%error, "database error");
                ApiError::Internal
            }
            AuthError::NotSetUp => coded(StatusCode::UNAUTHORIZED, "setup_required"),
            AuthError::AlreadySetUp => coded(StatusCode::CONFLICT, "already_set_up"),
            AuthError::BadSetupLink => coded(StatusCode::FORBIDDEN, "bad_setup_link"),
            AuthError::NoEnrollment => coded(StatusCode::CONFLICT, "no_enrollment"),
            AuthError::WrongCode { locked_until } => ApiError::CodedWith {
                status: StatusCode::UNPROCESSABLE_ENTITY,
                code: "wrong_code",
                message,
                extra: object(json!({ "field": "code", "locked_until": locked_until })),
            },
            AuthError::LockedOut { until } => ApiError::CodedWith {
                status: StatusCode::TOO_MANY_REQUESTS,
                code: "locked_out",
                message: "too many wrong codes: wait until the lockout ends".into(),
                extra: object(json!({ "field": "code", "locked_until": until })),
            },
            AuthError::BadName(_) => ApiError::Invalid(FieldError {
                field: "device",
                message,
            }),
        }
    }
}

fn object(value: Value) -> serde_json::Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => unreachable!("an object literal"),
    }
}

/// The value of cookie `name`, from every `Cookie` header.
pub fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .find_map(|pair| pair.trim().strip_prefix(name)?.strip_prefix('='))
}

/// A `Set-Cookie` value: only over HTTPS, never to scripts, never on
/// requests started by another site.
pub(super) fn set_cookie(name: &str, value: &str, max_age: i64) -> HeaderValue {
    HeaderValue::try_from(format!(
        "{name}={value}; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age={max_age}"
    ))
    .expect("cookie values are hex or base64url")
}

pub(super) fn clear_cookie(name: &str) -> HeaderValue {
    set_cookie(name, "", 0)
}

fn body<T>(input: Result<Json<T>, JsonRejection>) -> ApiResult<T> {
    Ok(input?.0)
}

/// `GET /api/auth`.
pub async fn state(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let auth = &state.auth;
    let set_up = auth.is_set_up().await?;
    let required = auth.device_required(caller.via).await;
    let status = match (&caller.device, set_up) {
        (Some(_), _) => "signed_in",
        (None, false) => "setup",
        (None, true) if required => "sign_in",
        (None, true) => "open",
    };
    let enrolling = !set_up
        && match cookie(&headers, SETUP_COOKIE) {
            Some(session) => auth.setup_enrollment(session).await.is_ok(),
            None => false,
        };
    // The page offers a passkey where one works.
    let passkey = match &caller.origin {
        Some(origin) => !passkeys::list(&state.db, origin)
            .await
            .map_err(AuthError::from)?
            .is_empty(),
        None => false,
    };
    Ok(Json(json!({
        "state": status,
        "passkey": passkey,
        // And a code, unless only passkeys do.
        "code": !caller.passkey_only,
        "server_time": auth.now(),
        "via": caller.via,
        "totp_required": required,
        "device": caller.device,
        "enrolling": enrolling,
        "locked_until": match caller.passkey_only && caller.device.is_none() {
            true => None,
            false => auth.locked_until().await,
        },
    })))
}

/// The secret being enrolled, for the setup page.
fn enrollment_view(auth: &Auth, enrollment: &Enrollment) -> Value {
    json!({
        "secret": totp::base32(&enrollment.secret),
        "uri": auth.otpauth_uri(&enrollment.secret),
        "issuer": totp::ISSUER,
        "digits": totp::DIGITS,
        "period": totp::STEP_SECONDS,
        "expires_at": enrollment.created_at + PENDING_LIFETIME,
    })
}

fn qr_response(auth: &Auth, enrollment: &Enrollment) -> Response {
    let svg = totp::qr_svg(&auth.otpauth_uri(&enrollment.secret));
    (
        [
            (header::CONTENT_TYPE, "image/svg+xml"),
            // Nothing in it may run, even opened on its own.
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; style-src 'unsafe-inline'",
            ),
        ],
        svg,
    )
        .into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimInput {
    token: String,
}

/// `POST /api/auth/setup/claim`.
pub async fn claim(
    State(state): State<AppState>,
    input: Result<Json<ClaimInput>, JsonRejection>,
) -> ApiResult<Response> {
    let input = body(input)?;
    let token = input.token.trim();
    if token.len() != 64 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(AuthError::BadSetupLink.into());
    }
    let session = state.auth.claim_setup(token).await?;
    let enrollment = state.auth.setup_enrollment(&session).await?;
    tracing::info!("setup link used: waiting for the first code");
    Ok((
        [(
            header::SET_COOKIE,
            set_cookie(SETUP_COOKIE, &session, PENDING_LIFETIME),
        )],
        Json(enrollment_view(&state.auth, &enrollment)),
    )
        .into_response())
}

async fn setup_enrollment(state: &AppState, headers: &HeaderMap) -> ApiResult<Enrollment> {
    let session = cookie(headers, SETUP_COOKIE).ok_or(AuthError::NoEnrollment)?;
    Ok(state.auth.setup_enrollment(session).await?)
}

/// `GET /api/auth/setup`.
pub async fn setup(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    let enrollment = setup_enrollment(&state, &headers).await?;
    Ok(Json(enrollment_view(&state.auth, &enrollment)))
}

/// `GET /api/auth/setup/qr.svg`.
pub async fn setup_qr(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Response> {
    let enrollment = setup_enrollment(&state, &headers).await?;
    Ok(qr_response(&state.auth, &enrollment))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignInInput {
    code: String,
    /// What to call this browser in the device list.
    device: String,
}

/// `POST /api/auth/setup/confirm`.
pub async fn confirm_setup(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    input: Result<Json<SignInInput>, JsonRejection>,
) -> ApiResult<Response> {
    let input = body(input)?;
    let session = cookie(&headers, SETUP_COOKIE).ok_or(AuthError::NoEnrollment)?;
    let signed_in = state
        .auth
        .confirm_setup(session, &input.code, &input.device, caller.via)
        .await?;
    Ok((
        AppendHeaders([
            (
                header::SET_COOKIE,
                set_cookie(COOKIE, &signed_in.cookie, COOKIE_MAX_AGE),
            ),
            (header::SET_COOKIE, clear_cookie(SETUP_COOKIE)),
        ]),
        Json(json!({ "device": signed_in.device })),
    )
        .into_response())
}

/// `POST /api/auth/sign-in`.
pub async fn sign_in(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    input: Result<Json<SignInInput>, JsonRejection>,
) -> ApiResult<Response> {
    let input = body(input)?;
    // Before the code is looked at: strangers cannot use up the attempts.
    if caller.passkey_only {
        return Err(ApiError::Coded {
            status: StatusCode::FORBIDDEN,
            code: "passkey_only",
            message: "only a passkey signs in here; codes work on the LAN".into(),
        });
    }
    let signed_in = state
        .auth
        .sign_in(&input.code, &input.device, caller.via)
        .await?;
    // A browser that was signed in already keeps one device, not two.
    if let Some(old) = &caller.device {
        state.auth.revoke(old.id).await?;
    }
    Ok((
        [(
            header::SET_COOKIE,
            set_cookie(COOKIE, &signed_in.cookie, COOKIE_MAX_AGE),
        )],
        Json(json!({ "device": signed_in.device })),
    )
        .into_response())
}

/// `POST /api/auth/sign-out`: forgets this device. Needs no code.
pub async fn sign_out(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> ApiResult<Response> {
    if let Some(device) = &caller.device {
        state.auth.revoke(device.id).await?;
    }
    Ok((
        StatusCode::NO_CONTENT,
        AppendHeaders([
            (header::SET_COOKIE, clear_cookie(COOKIE)),
            (header::SET_COOKIE, clear_cookie(passkeys::COOKIE)),
        ]),
    )
        .into_response())
}

/// `GET /api/devices`.
pub async fn devices(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> ApiResult<Json<Value>> {
    Ok(Json(json!({
        "devices": state.auth.devices().await?,
        "current": caller.device.map(|device| device.id),
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodeInput {
    pub(super) code: String,
}

/// `POST /api/devices/{id}/revoke`.
pub async fn revoke(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    id: Result<Path<i64>, PathRejection>,
    input: Result<Json<CodeInput>, JsonRejection>,
) -> ApiResult<Response> {
    let Path(id) = id?;
    let input = body(input)?;
    state.auth.verify_code(&input.code).await?;
    if !state.auth.revoke(id).await? {
        return Err(ApiError::NotFound);
    }
    let own = caller.device.is_some_and(|device| device.id == id);
    let mut response = StatusCode::NO_CONTENT.into_response();
    if own {
        for name in [COOKIE, passkeys::COOKIE] {
            response
                .headers_mut()
                .append(header::SET_COOKIE, clear_cookie(name));
        }
    }
    Ok(response)
}

/// `POST /api/totp/replace`: a new secret to enroll; the old one keeps
/// working until a code from the new one is entered.
pub async fn start_replace(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    input: Result<Json<CodeInput>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let device = caller.device()?.id;
    let input = body(input)?;
    state.auth.verify_code(&input.code).await?;
    state.auth.start_replace(device).await?;
    let enrollment = state.auth.replace_enrollment(device).await?;
    tracing::info!(device, "replacing the TOTP secret");
    Ok(Json(enrollment_view(&state.auth, &enrollment)))
}

/// `GET /api/totp/replace`.
pub async fn replace(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> ApiResult<Json<Value>> {
    let enrollment = state.auth.replace_enrollment(caller.device()?.id).await?;
    Ok(Json(enrollment_view(&state.auth, &enrollment)))
}

/// `GET /api/totp/replace/qr.svg`.
pub async fn replace_qr(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> ApiResult<Response> {
    let enrollment = state.auth.replace_enrollment(caller.device()?.id).await?;
    Ok(qr_response(&state.auth, &enrollment))
}

/// `POST /api/totp/replace/confirm`.
pub async fn confirm_replace(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    input: Result<Json<CodeInput>, JsonRejection>,
) -> ApiResult<StatusCode> {
    let device = caller.device()?.id;
    let input = body(input)?;
    state.auth.confirm_replace(device, &input.code).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookies_are_found_by_their_exact_name() {
        let mut headers = HeaderMap::new();
        headers.append(
            header::COOKIE,
            "__Host-lan-c0d3r-setup=aa; other=1".parse().unwrap(),
        );
        assert_eq!(cookie(&headers, COOKIE), None);
        assert_eq!(cookie(&headers, SETUP_COOKIE), Some("aa"));
        headers.append(header::COOKIE, "x=2;__Host-lan-c0d3r=bb".parse().unwrap());
        assert_eq!(cookie(&headers, COOKIE), Some("bb"));
        assert_eq!(cookie(&headers, "x"), Some("2"));
        assert_eq!(cookie(&headers, "missing"), None);
    }

    #[test]
    fn cookies_are_secure_http_only_and_strict() {
        assert_eq!(
            set_cookie(COOKIE, "1.ab.cd", 60),
            "__Host-lan-c0d3r=1.ab.cd; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age=60"
        );
    }

    #[test]
    fn only_the_auth_routes_and_health_are_public() {
        for path in [
            "/api/auth",
            "/api/auth/sign-in",
            "/api/auth/setup/qr.svg",
            "/api/health",
        ] {
            assert!(is_public(path), "{path}");
        }
        for path in [
            "/api/authx",
            "/api/devices",
            "/api/machines",
            "/api/totp/replace",
            "/api",
        ] {
            assert!(!is_public(path), "{path}");
        }
    }
}
