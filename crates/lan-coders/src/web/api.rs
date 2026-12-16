//! The JSON API under `/api`. Its responses are never cached.
//!
//! Errors are `{"error": "...", "field": "..."}`, `field` naming the input
//! field at fault when there is one.

use axum::Json;
use axum::Router;
use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::Serialize;
use serde_json::{Value, json};

use super::static_files::CACHE_NONE;
use crate::db::Db;
use crate::machines::{FieldError, Machine, MachineInput, PowerMethod, StoreError};
use crate::net;
use crate::power::{self, WolSender};
use crate::probe::{self, Status, StatusBoard};

/// What the handlers share.
#[derive(Clone)]
pub struct AppState {
    pub db: Db,
    pub status: StatusBoard,
    pub wol: WolSender,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/machines", get(list_machines).post(create_machine))
        .route(
            "/machines/{id}",
            get(get_machine).put(update_machine).delete(delete_machine),
        )
        .route("/machines/{id}/wake", post(wake_machine))
        .route("/machines/{id}/check", post(check_machine))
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
    Internal,
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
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
            ApiError::Internal => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal error: see the server log".to_string(),
                None,
            ),
        };
        let body = match field {
            Some(field) => json!({ "error": message, "field": field }),
            None => json!({ "error": message }),
        };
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

impl From<JsonRejection> for ApiError {
    fn from(rejection: JsonRejection) -> Self {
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

type ApiResult<T> = Result<T, ApiError>;

async fn health() -> Json<Value> {
    Json(json!({ "status": "ok", "version": env!("CARGO_PKG_VERSION") }))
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

/// A machine and its latest status.
#[derive(Serialize)]
struct MachineView {
    #[serde(flatten)]
    machine: Machine,
    status: Status,
}

impl AppState {
    fn view(&self, machine: Machine) -> MachineView {
        MachineView {
            status: self.status.status(&machine),
            machine,
        }
    }

    async fn machine(&self, id: Result<Path<i64>, PathRejection>) -> ApiResult<Machine> {
        let Path(id) = id?;
        self.db.get_machine(id).await?.ok_or(ApiError::NotFound)
    }
}

/// Lists the machines. Listing counts as someone looking: the prober keeps
/// their statuses fresh for a while.
async fn list_machines(State(state): State<AppState>) -> ApiResult<Json<Vec<MachineView>>> {
    state.status.watch();
    let machines = state.db.list_machines().await?;
    Ok(Json(
        machines
            .into_iter()
            .map(|machine| state.view(machine))
            .collect(),
    ))
}

async fn get_machine(
    State(state): State<AppState>,
    id: Result<Path<i64>, PathRejection>,
) -> ApiResult<Json<MachineView>> {
    let machine = state.machine(id).await?;
    Ok(Json(state.view(machine)))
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
    Ok((StatusCode::CREATED, Json(state.view(machine))))
}

async fn update_machine(
    State(state): State<AppState>,
    id: Result<Path<i64>, PathRejection>,
    input: Result<Json<MachineInput>, JsonRejection>,
) -> ApiResult<Json<MachineView>> {
    let Path(id) = id?;
    let Json(input) = input?;
    let fields = input.validate().map_err(ApiError::Invalid)?;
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
    Ok(Json(state.view(machine)))
}

async fn delete_machine(
    State(state): State<AppState>,
    id: Result<Path<i64>, PathRejection>,
) -> ApiResult<StatusCode> {
    let machine = state.machine(id).await?;
    if !state.db.delete_machine(machine.id).await? {
        return Err(ApiError::NotFound);
    }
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

/// Probes a machine now.
async fn check_machine(
    State(state): State<AppState>,
    id: Result<Path<i64>, PathRejection>,
) -> ApiResult<Json<MachineView>> {
    let machine = state.machine(id).await?;
    let status = probe::check(&machine).await;
    state.status.record(&machine, status);
    Ok(Json(state.view(machine)))
}
