//! The JSON API under `/api`. Its responses are never cached.
//!
//! Errors are `{"error": "...", "field": "...", "code": "..."}`: `field`
//! names the input field at fault, when there is one; `code` tells SSH
//! failures apart (`host_key_changed`, `key_refused`, `unreachable`, ...).

use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::extract::rejection::{JsonRejection, PathRejection, QueryRejection};
use axum::extract::{DefaultBodyLimit, Extension, Path, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Semaphore;

use super::static_files::CACHE_NONE;
use super::{auth, events, profiles, sessions, terminal, tunnel};
use crate::access::{Access, AccessError, Enrollment, Rotation, SshState, Summary, TmuxInstall};
use crate::db::{Db, DbError};
use crate::keys::PinError;
use crate::machines::{FieldError, Machine, MachineInput, PowerMethod, StoreError};
use crate::net;
use crate::power::{self, WolSender};
use crate::probe::{self, Reachability, Status, StatusBoard};
use crate::ssh::SshError;

/// What the handlers share.
#[derive(Clone)]
pub struct AppState {
    pub(super) passkeys: Arc<super::passkeys::Challenges>,
    /// The tunnel passkey being registered, if any.
    pub(super) registration: Arc<super::tunnel_passkeys::Registration>,
    pub(super) tunnel_passkeys: crate::tunnel::passkeys::Gate,
    pub(super) updates: Arc<super::updates::Cache>,
    pub db: Db,
    /// Access control: the TOTP secret and the devices.
    pub auth: crate::auth::Auth,
    pub status: StatusBoard,
    pub wol: WolSender,
    pub access: Access,
    pub ci: crate::ci::Manager,
    pub integrations: Arc<crate::ci::integrations::Integrations>,
    /// One permit per open terminal.
    pub terminals: Arc<Semaphore>,
    pub(super) events: events::Hub,
    pub(super) windows_helper_install: Arc<Semaphore>,
    pub(super) drops: Arc<Semaphore>,
    ssh_enrollment: Arc<Semaphore>,
    /// Root-managed local broker socket. Not a web setting; injectable by tests.
    pub host_terminal_socket: std::path::PathBuf,
    /// The tunnel, and the HTTPS client it uses.
    pub tunnel: crate::tunnel::Tunnel,
}

impl AppState {
    pub fn new(db: Db, status: StatusBoard, wol: WolSender, auth: crate::auth::Auth) -> Self {
        AppState {
            passkeys: Arc::default(),
            tunnel_passkeys: crate::tunnel::passkeys::Gate::new(db.clone(), auth.clock().clone()),
            registration: Arc::default(),
            updates: Arc::default(),
            access: Access::new(db.clone()),
            ci: crate::ci::Manager::default(),
            integrations: Arc::new(crate::ci::integrations::Integrations::new(db.clone())),
            tunnel: crate::tunnel::Tunnel::new(
                db.clone(),
                auth.clone(),
                crate::tunnel::Https::new(),
            ),
            auth,
            db,
            status,
            wol,
            terminals: Arc::new(Semaphore::new(terminal::MAX_TERMINALS)),
            events: events::Hub::default(),
            windows_helper_install: Arc::new(Semaphore::new(1)),
            drops: Arc::new(Semaphore::new(1)),
            ssh_enrollment: Arc::new(Semaphore::new(1)),
            host_terminal_socket: crate::host_terminal::SOCKET.into(),
        }
    }
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .merge(super::passkeys::routes())
        .merge(super::tunnel_passkeys::routes())
        .route("/health", get(health))
        .route("/events", get(events::connect))
        .route(
            "/integrations/forgejo/complete",
            post(super::integrations::forgejo_complete),
        )
        .route(
            "/integrations/forgejo/.well-known/openid-configuration",
            get(super::integrations::forgejo_metadata),
        )
        .route(
            "/integrations/forgejo/.well-known/jwks.json",
            get(super::integrations::forgejo_keys),
        )
        .route("/integrations", get(super::integrations::list))
        .route("/integrations/start", post(super::integrations::start))
        .route("/integrations/finish", post(super::integrations::finish))
        .route(
            "/integrations/{provider}/disconnect",
            post(super::integrations::disconnect),
        )
        .route(
            "/integrations/{provider}/repositories",
            get(super::integrations::repositories),
        )
        .route("/host", get(super::host::overview))
        .route(
            "/updates",
            get(super::updates::status).put(super::updates::save),
        )
        .route("/updates/check", post(super::updates::check))
        .route("/updates/install", post(super::updates::install))
        .route("/auth", get(auth::state))
        .route("/auth/setup", get(auth::setup))
        .route("/auth/setup/claim", post(auth::claim))
        .route("/auth/setup/qr.svg", get(auth::setup_qr))
        .route("/auth/setup/confirm", post(auth::confirm_setup))
        .route("/auth/sign-in", post(auth::sign_in))
        .route("/auth/sign-out", post(auth::sign_out))
        .route("/devices", get(auth::devices))
        .route("/devices/{id}/revoke", post(auth::revoke))
        .route(
            "/totp/replace",
            get(auth::replace).post(auth::start_replace),
        )
        .route("/totp/replace/qr.svg", get(auth::replace_qr))
        .route("/totp/replace/confirm", post(auth::confirm_replace))
        .route(
            "/tunnel",
            get(tunnel::get).put(tunnel::save).delete(tunnel::remove),
        )
        .route("/tunnel/discover", post(tunnel::discover))
        .route("/tunnel/scan", post(tunnel::scan))
        .route("/tunnel/access", post(tunnel::set_access))
        .route("/tunnel/retry", post(tunnel::retry))
        .route("/tunnel/check", post(tunnel::check))
        .route(
            "/tunnel/key/next",
            post(tunnel::create_next_key).delete(tunnel::discard_next_key),
        )
        .route("/tunnel/key/next/try", post(tunnel::try_next_key))
        .route("/tunnel/probe/{nonce}", get(tunnel::probe))
        .route("/tunnel/guarded-probe/{nonce}", get(tunnel::probe))
        .route("/machines", get(list_machines).post(create_machine))
        .route(
            "/machines/{id}",
            get(get_machine).put(update_machine).delete(delete_machine),
        )
        .route(
            "/machines/{id}/ci",
            get(super::ci::get).post(super::ci::enable),
        )
        .route("/machines/{id}/ci/disable", post(super::ci::disable))
        .route("/machines/{id}/ci/revoke", post(super::ci::revoke))
        .route("/machines/{id}/files", post(super::files::handle))
        .route(
            "/machines/{id}/sessions/{name}/drop",
            post(super::drops::upload),
        )
        .route("/machines/{id}/wake", post(wake_machine))
        .route("/machines/{id}/check", post(check_machine))
        .route("/machines/{id}/sleep", post(sleep_machine))
        .route("/machines/{id}/ssh", get(get_ssh))
        .route("/machines/{id}/ssh/scan", post(scan_host_key))
        .route("/machines/{id}/ssh/pin", post(pin_host_key))
        .route("/machines/{id}/ssh/detect", post(detect))
        .route(
            "/machines/{id}/ssh/enroll",
            post(enroll_ssh).layer(DefaultBodyLimit::max(16 * 1024)),
        )
        .route(
            "/machines/{id}/ssh/install-tmux",
            get(get_install_tmux).post(install_tmux),
        )
        .route("/machines/{id}/ssh/rotate", post(rotate_key))
        .route("/machines/{id}/ssh/reset", post(reset_key))
        .route(
            "/machines/{id}/sessions",
            get(sessions::list).post(sessions::create),
        )
        .route("/machines/{id}/usage", get(sessions::usage))
        .route("/machines/{id}/usage/codex", get(sessions::codex_usage))
        .route("/machines/{id}/screen", get(super::screen::attach))
        .route("/settings", get(get_settings).put(update_settings))
        .route(
            "/machines/{id}/screen/setup-script",
            get(get_screen_setup_script).post(stage_screen_setup_script),
        )
        .route(
            "/machines/{id}/screen/wayvnc-service",
            post(enable_wayvnc_service),
        )
        .route("/machines/{id}/sessions/{name}", delete(sessions::kill))
        .route(
            "/machines/{id}/sessions/{name}/restart",
            post(sessions::restart),
        )
        .route(
            "/machines/{id}/sessions/{name}/remote-control",
            post(sessions::remote_control),
        )
        .route("/machines/{id}/sessions/{name}/links", get(sessions::links))
        .route("/profiles", get(profiles::list).post(profiles::create))
        .route(
            "/profiles/{id}",
            get(profiles::get)
                .put(profiles::update)
                .delete(profiles::delete),
        )
        .route("/profiles/{id}/reset", post(profiles::reset))
        .route(
            "/machines/{id}/sessions/{name}/attach",
            get(terminal::attach),
        )
        .route("/machines/{id}/host-shell", get(terminal::host_shell))
        .route("/host/shell", get(terminal::local_host_shell))
        .route(
            "/machines/{id}/ssh/install-windows-helper",
            post(install_windows_helper),
        )
        .fallback(not_found)
        .with_state(state)
        .layer(middleware::map_response(no_store))
}

#[derive(Debug)]
pub enum ApiError {
    NotFound,
    BadRequest {
        status: StatusCode,
        message: String,
    },
    Invalid(FieldError),
    Conflict {
        message: String,
        field: Option<&'static str>,
    },
    BadGateway(String),
    /// A failure the UI acts on by its code.
    Coded {
        status: StatusCode,
        code: &'static str,
        message: String,
    },
    /// A coded failure with more fields in its body, such as `locked_until`.
    CodedWith {
        status: StatusCode,
        code: &'static str,
        message: String,
        extra: serde_json::Map<String, Value>,
    },
    Internal,
}

impl ApiError {
    /// The status and the JSON body this error is answered with.
    pub fn parts(self) -> (StatusCode, Value) {
        match self {
            ApiError::Coded {
                status,
                code,
                message,
            } => return (status, json!({ "error": message, "code": code })),
            ApiError::CodedWith {
                status,
                code,
                message,
                mut extra,
            } => {
                extra.insert("error".into(), message.into());
                extra.insert("code".into(), code.into());
                return (status, Value::Object(extra));
            }
            _ => {}
        }
        let (status, message, field) = match self {
            ApiError::NotFound => (StatusCode::NOT_FOUND, "not found".to_string(), None),
            ApiError::BadRequest { status, message } => (status, message, None),
            ApiError::Invalid(error) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                error.message,
                Some(error.field),
            ),
            ApiError::Conflict { message, field } => (StatusCode::CONFLICT, message, field),
            ApiError::BadGateway(message) => (StatusCode::BAD_GATEWAY, message, None),
            ApiError::Coded { .. } | ApiError::CodedWith { .. } | ApiError::Internal => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal error: see the server log".to_string(),
                None,
            ),
        };
        let body = match field {
            Some(field) => json!({ "error": message, "field": field }),
            None => json!({ "error": message }),
        };
        (status, body)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, body) = self.parts();
        (status, Json(body)).into_response()
    }
}

impl From<StoreError> for ApiError {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::NameTaken => ApiError::Conflict {
                message: error.to_string(),
                field: Some("name"),
            },
            StoreError::Db(error) => {
                tracing::error!(%error, "database error");
                ApiError::Internal
            }
        }
    }
}

impl From<DbError> for ApiError {
    fn from(error: DbError) -> Self {
        tracing::error!(%error, "database error");
        ApiError::Internal
    }
}

impl From<AccessError> for ApiError {
    fn from(error: AccessError) -> Self {
        let (status, code) = match &error {
            AccessError::Db(error) => {
                tracing::error!(%error, "database error");
                return ApiError::Internal;
            }
            AccessError::NotPinned => (StatusCode::CONFLICT, "host_key_not_pinned"),
            AccessError::Unsupported(_) => (StatusCode::CONFLICT, "unsupported"),
            AccessError::Remote(_) => (StatusCode::BAD_GATEWAY, "remote_command"),
            AccessError::Ssh(SshError::HostKeyChanged { .. }) => {
                (StatusCode::CONFLICT, "host_key_changed")
            }
            AccessError::Ssh(SshError::KeyRefused) => (StatusCode::CONFLICT, "key_refused"),
            AccessError::Ssh(SshError::PasswordRefused) => {
                (StatusCode::CONFLICT, "password_refused")
            }
            AccessError::Ssh(SshError::Unresolved(_)) => (StatusCode::BAD_GATEWAY, "unresolved"),
            AccessError::Ssh(SshError::Unreachable(_)) => (StatusCode::BAD_GATEWAY, "unreachable"),
            AccessError::Ssh(SshError::Timeout(_)) => (StatusCode::GATEWAY_TIMEOUT, "timeout"),
            AccessError::Ssh(SshError::Protocol(_)) => (StatusCode::BAD_GATEWAY, "ssh"),
        };
        ApiError::Coded {
            status,
            code,
            message: error.to_string(),
        }
    }
}

impl From<JsonRejection> for ApiError {
    fn from(rejection: JsonRejection) -> Self {
        ApiError::BadRequest {
            status: rejection.status(),
            message: rejection.body_text(),
        }
    }
}

impl From<QueryRejection> for ApiError {
    fn from(rejection: QueryRejection) -> Self {
        ApiError::BadRequest {
            status: rejection.status(),
            message: rejection.body_text(),
        }
    }
}

impl From<PathRejection> for ApiError {
    fn from(_: PathRejection) -> Self {
        ApiError::NotFound
    }
}

pub type ApiResult<T> = Result<T, ApiError>;

/// Strangers on the Internet are not told the version.
async fn health(
    State(state): State<AppState>,
    Extension(caller): Extension<super::auth::Caller>,
) -> Json<Value> {
    let known = caller.via == crate::auth::Via::Lan
        || caller.device.is_some()
        || !state.auth.device_required(caller.via).await;
    Json(match known {
        true => json!({ "status": "ok", "version": env!("CARGO_PKG_VERSION") }),
        false => json!({ "status": "ok" }),
    })
}

async fn not_found() -> ApiError {
    ApiError::NotFound
}

async fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static(CACHE_NONE));
    response
}

/// A machine, its latest status and its SSH set-up.
#[derive(Serialize)]
pub(super) struct MachineView {
    #[serde(flatten)]
    pub(super) machine: Machine,
    pub(super) status: Status,
    pub(super) ssh: Summary,
    ci_runner: crate::ci::View,
}

impl AppState {
    async fn view(&self, machine: Machine) -> ApiResult<MachineView> {
        Ok(MachineView {
            status: self.status.status(&machine),
            ssh: self.access.summary(machine.id).await?,
            ci_runner: self.ci.view(machine.id),
            machine,
        })
    }

    pub async fn machine(&self, id: Result<Path<i64>, PathRejection>) -> ApiResult<Machine> {
        let Path(id) = id?;
        self.db.get_machine(id).await?.ok_or(ApiError::NotFound)
    }
}

/// Lists the machines. Listing counts as someone looking: the prober keeps
/// their statuses fresh for a while.
async fn list_machines(State(state): State<AppState>) -> ApiResult<Json<Vec<MachineView>>> {
    Ok(Json(machine_views(&state).await?))
}

pub(super) async fn machine_views(state: &AppState) -> ApiResult<Vec<MachineView>> {
    state.status.watch();
    let mut views = Vec::new();
    for machine in state.db.list_machines().await? {
        views.push(state.view(machine).await?);
    }
    Ok(views)
}

async fn get_machine(
    State(state): State<AppState>,
    id: Result<Path<i64>, PathRejection>,
) -> ApiResult<Json<MachineView>> {
    let machine = state.machine(id).await?;
    Ok(Json(state.view(machine).await?))
}

async fn create_machine(
    State(state): State<AppState>,
    input: Result<Json<MachineInput>, JsonRejection>,
) -> ApiResult<(StatusCode, Json<MachineView>)> {
    let Json(input) = input?;
    let fields = input.validate().map_err(ApiError::Invalid)?;
    let machine = state.db.create_machine(fields).await?;
    tracing::info!(
        machine = machine.name,
        host = machine.host,
        "machine registered"
    );
    Ok((StatusCode::CREATED, Json(state.view(machine).await?)))
}

async fn update_machine(
    State(state): State<AppState>,
    id: Result<Path<i64>, PathRejection>,
    input: Result<Json<MachineInput>, JsonRejection>,
) -> ApiResult<Json<MachineView>> {
    let Path(id) = id?;
    let Json(input) = input?;
    let fields = input.validate().map_err(ApiError::Invalid)?;
    let _guard = state.ci.operations.lock().await;
    if state.ci.active(id) {
        return Err(ci_busy());
    }
    let machine = state
        .db
        .update_machine(id, fields)
        .await?
        .ok_or(ApiError::NotFound)?;
    tracing::info!(
        machine = machine.name,
        host = machine.host,
        "machine updated"
    );
    Ok(Json(state.view(machine).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteOptions {
    /// Also remove lan-c0d3r' lines from the machine's `authorized_keys`.
    #[serde(default)]
    remove_line: bool,
}

/// Deletes a machine. With `?remove_line=true`, its line is removed from the
/// machine first, and nothing is deleted if that fails.
async fn delete_machine(
    State(state): State<AppState>,
    id: Result<Path<i64>, PathRejection>,
    options: Result<Query<DeleteOptions>, QueryRejection>,
) -> ApiResult<StatusCode> {
    let Query(options) = options?;
    let _guard = state.ci.operations.lock().await;
    let machine = state.machine(id).await?;
    if state.ci.active(machine.id) {
        return Err(ci_busy());
    }
    if !state.access.delete(&machine, options.remove_line).await? {
        return Err(ApiError::NotFound);
    }
    state.ci.clear(machine.id);
    tracing::info!(machine = machine.name, "machine deleted");
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
struct WakeFailure {
    target: String,
    error: String,
}

#[derive(Serialize)]
struct WakeReport {
    sent_to: Vec<String>,
    failed: Vec<WakeFailure>,
}

/// Sends Wake-on-LAN magic packets to a machine.
async fn wake_machine(
    State(state): State<AppState>,
    id: Result<Path<i64>, PathRejection>,
) -> ApiResult<(StatusCode, Json<WakeReport>)> {
    let machine = state.machine(id).await?;
    if machine.power_method == PowerMethod::None {
        return Err(ApiError::Conflict {
            message: "this machine has no power-on method".into(),
            field: Some("power_method"),
        });
    }
    let Some(mac) = machine.mac else {
        return Err(ApiError::Conflict {
            message: "set the machine's MAC address to wake it".into(),
            field: Some("mac"),
        });
    };
    // A host name gives no address to pick the subnet by: use the one the
    // last probe resolved, if any.
    let address = machine
        .ipv4()
        .or(match state.status.status(&machine).address {
            Some(std::net::IpAddr::V4(address)) => Some(address),
            _ => None,
        });
    let targets = power::wake_targets(
        machine.wol_target,
        machine.wol_port,
        address,
        &net::read_routes(),
    );
    let results = state.wol.send(&power::magic_packet(mac), &targets).await;

    let mut report = WakeReport {
        sent_to: Vec::new(),
        failed: Vec::new(),
    };
    for result in results {
        match result.error {
            None => report.sent_to.push(result.target.to_string()),
            Some(error) => report.failed.push(WakeFailure {
                target: result.target.to_string(),
                error,
            }),
        }
    }
    if report.sent_to.is_empty() {
        let errors: Vec<String> = report
            .failed
            .iter()
            .map(|failure| format!("{}: {}", failure.target, failure.error))
            .collect();
        tracing::warn!(machine = machine.name, errors = ?errors, "wake failed");
        return Err(ApiError::BadGateway(format!(
            "could not send the magic packet ({})",
            errors.join("; ")
        )));
    }
    tracing::info!(machine = machine.name, %mac, sent_to = ?report.sent_to, "wake sent");
    state.status.woken(&machine);
    Ok((StatusCode::ACCEPTED, Json(report)))
}

/// Probes a machine now and, when SSH is set up and it answers, detects
/// what it has.
async fn check_machine(
    State(state): State<AppState>,
    id: Result<Path<i64>, PathRejection>,
) -> ApiResult<Json<MachineView>> {
    let machine = state.machine(id).await?;
    let status = probe::check(&machine).await;
    let online = status.state == Reachability::Online;
    state.status.record(&machine, status);
    // With SSH set up, a machine that answers is also detected again, so the
    // tools it has stay current. The background prober never logs in.
    if online && state.access.summary(machine.id).await?.state == SshState::Ready {
        state
            .access
            .detect_with_banner(
                &machine,
                state.status.status(&machine).ssh_banner.as_deref(),
            )
            .await?;
    }
    Ok(Json(state.view(machine).await?))
}

fn ci_busy() -> ApiError {
    ApiError::Conflict { message: "Disable the CI runner and wait for its slot to finish before changing, deleting or sleeping this machine.".into(), field: None }
}

/// Puts a machine to sleep over SSH.
async fn sleep_machine(
    State(state): State<AppState>,
    id: Result<Path<i64>, PathRejection>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let _guard = state.ci.operations.lock().await;
    let machine = state.machine(id).await?;
    if state.ci.active(machine.id) {
        return Err(ci_busy());
    }
    state.access.sleep(&machine).await?;
    Ok((StatusCode::ACCEPTED, Json(json!({ "sleeping": true }))))
}

/// The machine's SSH set-up: its key's line, the command that adds it,
/// and its host key.
async fn get_ssh(
    State(state): State<AppState>,
    id: Result<Path<i64>, PathRejection>,
) -> ApiResult<Json<Enrollment>> {
    let machine = state.machine(id).await?;
    Ok(Json(state.access.enrollment(&machine).await?))
}

/// Fetches the host key the machine shows, for the user to compare with
/// the one the machine prints.
async fn scan_host_key(
    State(state): State<AppState>,
    id: Result<Path<i64>, PathRejection>,
) -> ApiResult<Json<Enrollment>> {
    let machine = state.machine(id).await?;
    state.access.scan(&machine).await?;
    Ok(Json(state.access.enrollment(&machine).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PinInput {
    /// The fingerprint the user was shown and confirmed.
    fingerprint: String,
}

async fn pin_host_key(
    State(state): State<AppState>,
    id: Result<Path<i64>, PathRejection>,
    input: Result<Json<PinInput>, JsonRejection>,
) -> ApiResult<Json<Enrollment>> {
    let machine = state.machine(id).await?;
    let Json(input) = input?;
    match state.access.pin(&machine, input.fingerprint).await? {
        Ok(_) => Ok(Json(state.access.enrollment(&machine).await?)),
        Err(PinError::NothingOffered) => Err(ApiError::Coded {
            status: StatusCode::CONFLICT,
            code: "nothing_offered",
            message: "fetch the machine's host key first".into(),
        }),
        Err(PinError::FingerprintMismatch) => Err(ApiError::Coded {
            status: StatusCode::CONFLICT,
            code: "fingerprint_mismatch",
            message: "that is not the fingerprint of the key the machine showed: fetch it again"
                .into(),
        }),
    }
}

#[derive(Serialize)]
struct ScreenSetupScript {
    path: String,
    run_command: String,
    script: &'static str,
}

fn screen_setup_response(path: String) -> ScreenSetupScript {
    ScreenSetupScript {
        run_command: format!("sudo sh {path}"),
        path,
        script: crate::remote::SETUP_X11VNC_SCRIPT,
    }
}

/// Returns the reviewed `x11vnc` systemd setup script without touching the host.
async fn get_screen_setup_script(
    State(state): State<AppState>,
    id: Result<Path<i64>, PathRejection>,
) -> ApiResult<Json<ScreenSetupScript>> {
    let _machine = state.machine(id).await?;
    Ok(Json(screen_setup_response(
        crate::remote::SETUP_X11VNC_PATH.to_string(),
    )))
}

/// Copies the reviewed `x11vnc` setup script onto the host (`0600`, no symlinks).
async fn stage_screen_setup_script(
    State(state): State<AppState>,
    id: Result<Path<i64>, PathRejection>,
) -> ApiResult<Json<ScreenSetupScript>> {
    let machine = state.machine(id).await?;
    let path = state.access.stage_x11vnc_script(&machine).await?;
    Ok(Json(screen_setup_response(path)))
}

#[derive(Serialize)]
struct WayvncServiceResult {
    path: String,
}

/// Creates and enables `~/.config/systemd/user/wayvnc.service` (no `sudo`).
async fn enable_wayvnc_service(
    State(state): State<AppState>,
    id: Result<Path<i64>, PathRejection>,
) -> ApiResult<Json<WayvncServiceResult>> {
    let machine = state.machine(id).await?;
    let path = state.access.enable_wayvnc_service(&machine).await?;
    Ok(Json(WayvncServiceResult { path }))
}

#[derive(Serialize)]
struct AppSettings {
    terminal_scroll: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateSettings {
    terminal_scroll: Option<String>,
}

async fn get_settings(State(state): State<AppState>) -> ApiResult<Json<AppSettings>> {
    Ok(Json(AppSettings {
        terminal_scroll: state.db.terminal_scroll().await?,
    }))
}

async fn update_settings(
    State(state): State<AppState>,
    input: Result<Json<UpdateSettings>, JsonRejection>,
) -> ApiResult<Json<AppSettings>> {
    let Json(input) = input?;
    if let Some(mode) = input.terminal_scroll {
        if mode != "tmux" && mode != "xterm" {
            return Err(ApiError::Invalid(FieldError {
                field: "terminal_scroll",
                message: "must be 'tmux' or 'xterm'".into(),
            }));
        }
        state.db.set_terminal_scroll(&mode).await?;
    }
    Ok(Json(AppSettings {
        terminal_scroll: state.db.terminal_scroll().await?,
    }))
}

/// No Debug derive and no echoing extractor errors: this carries secrets.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EnrollSshInput {
    user: String,
    host: String,
    port: u16,
    fingerprint: String,
    password: String,
    windows: bool,
    code: String,
}

async fn enroll_ssh(
    State(state): State<AppState>,
    Extension(caller): Extension<auth::Caller>,
    id: Result<Path<i64>, PathRejection>,
    input: Result<Json<EnrollSshInput>, JsonRejection>,
) -> ApiResult<Json<Enrollment>> {
    caller.device()?;
    let Json(input) = input.map_err(|_| ApiError::BadRequest {
        status: StatusCode::BAD_REQUEST,
        message: "Invalid SSH enrollment request.".into(),
    })?;
    if input.password.is_empty() || input.password.len() > 4096 || input.password.contains('\0') {
        return Err(ApiError::BadRequest {
            status: StatusCode::BAD_REQUEST,
            message: "Enter the SSH account password (up to 4096 bytes).".into(),
        });
    }
    let _permit = state
        .ssh_enrollment
        .clone()
        .try_acquire_owned()
        .map_err(|_| ApiError::Conflict {
            field: None,
            message: "Another automatic SSH enrollment is running. Try again when it finishes."
                .into(),
        })?;
    // Serialize with machine edits/deletion. The password only goes to the
    // registered account and address the user saw.
    let _guard = state
        .ci
        .operations
        .try_lock()
        .map_err(|_| ApiError::Conflict {
            field: None,
            message: "Another machine operation is running. Try again when it finishes.".into(),
        })?;
    let machine = state.machine(id).await?;
    if input.host != machine.host
        || input.port != machine.ssh_port
        || input.user != machine.ssh_user
    {
        return Err(ApiError::Conflict {
            field: None,
            message: "The machine's SSH address changed. Reopen setup.".into(),
        });
    }
    if state.ci.active(machine.id) {
        return Err(ci_busy());
    }
    state.auth.verify_code(&input.code).await?;
    state
        .access
        .enroll_password(&machine, &input.fingerprint, input.windows, input.password)
        .await?;
    Ok(Json(state.access.enrollment(&machine).await?))
}

/// Connects to the machine and detects what it has.
async fn detect(
    State(state): State<AppState>,
    id: Result<Path<i64>, PathRejection>,
) -> ApiResult<Json<Enrollment>> {
    let machine = state.machine(id).await?;
    state
        .access
        .detect_with_banner(
            &machine,
            state.status.status(&machine).ssh_banner.as_deref(),
        )
        .await?;
    Ok(Json(state.access.enrollment(&machine).await?))
}

/// Explicit user request to install the version-matched signed Windows helper.
async fn install_windows_helper(
    State(state): State<AppState>,
    id: Result<Path<i64>, PathRejection>,
) -> ApiResult<Json<Enrollment>> {
    let machine = state.machine(id).await?;
    let _permit = state
        .windows_helper_install
        .clone()
        .try_acquire_owned()
        .map_err(|_| ApiError::Conflict {
            message: "Another Windows helper installation is already running.".into(),
            field: None,
        })?;
    state.access.install_windows_helper(&machine).await?;
    Ok(Json(state.access.enrollment(&machine).await?))
}

/// Starts installing tmux with the machine's Homebrew in the background,
/// streaming output into an in-memory log buffer; returns the live status.
async fn install_tmux(
    State(state): State<AppState>,
    id: Result<Path<i64>, PathRejection>,
) -> ApiResult<(StatusCode, Json<TmuxInstall>)> {
    let machine = state.machine(id).await?;
    let install = state.access.start_install_tmux(&machine).await?;
    Ok((StatusCode::ACCEPTED, Json(install)))
}

/// The latest tmux installation status and log for a machine, or `null`.
async fn get_install_tmux(
    State(state): State<AppState>,
    id: Result<Path<i64>, PathRejection>,
) -> ApiResult<Json<Option<TmuxInstall>>> {
    let machine = state.machine(id).await?;
    Ok(Json(state.access.tmux_install(machine.id)))
}

async fn rotate_key(
    State(state): State<AppState>,
    id: Result<Path<i64>, PathRejection>,
) -> ApiResult<Json<Rotation>> {
    let machine = state.machine(id).await?;
    Ok(Json(state.access.rotate(&machine).await?))
}

/// Replaces the machine's key with a new one that is not on the machine
/// yet: for when the old one stopped working.
async fn reset_key(
    State(state): State<AppState>,
    id: Result<Path<i64>, PathRejection>,
) -> ApiResult<Json<Enrollment>> {
    let machine = state.machine(id).await?;
    state.access.reset_key(&machine).await?;
    Ok(Json(state.access.enrollment(&machine).await?))
}
