//! CI activation is a sensitive action: a currently signed-in device, fresh TOTP,
//! and an explicit acknowledgement of the trust boundary are required.

use axum::Json;
use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use serde::Deserialize;

use super::api::{ApiError, ApiResult, AppState};
use super::auth::Caller;
use crate::access::SshState;
use crate::ci::{Config, View};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Enable {
    config: Config,
    token: String,
    code: String,
    trusted_workflows: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Revoke {
    code: String,
}

pub(super) async fn get(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    id: Result<Path<i64>, PathRejection>,
) -> ApiResult<Json<View>> {
    caller.device()?;
    let machine = state.machine(id).await?;
    Ok(Json(state.ci.view(machine.id)))
}

pub(super) async fn enable(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    id: Result<Path<i64>, PathRejection>,
    input: Result<Json<Enable>, JsonRejection>,
) -> ApiResult<(StatusCode, Json<View>)> {
    caller.device()?;
    // Never return JsonRejection's body text on this endpoint: it may describe
    // a request containing a secret token or authenticator code.
    let Json(input) = input.map_err(|_| ApiError::BadRequest {
        status: StatusCode::BAD_REQUEST,
        message: "Invalid runner configuration.".into(),
    })?;
    if !input.trusted_workflows {
        return Err(ApiError::BadRequest {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            message:
                "Confirm that this dedicated runner is restricted to trusted private workflows."
                    .into(),
        });
    }
    input
        .config
        .validate()
        .map_err(|message| ApiError::BadRequest {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            message,
        })?;
    let _guard = state.ci.operations.lock().await;
    let machine = state.machine(id).await?;
    if state.ci.active(machine.id) {
        return Err(ApiError::Conflict {
            field: None,
            message: "A CI runner is already active or draining.".into(),
        });
    }
    if state.access.summary(machine.id).await?.state != SshState::Ready {
        return Err(ApiError::Conflict {
            field: None,
            message: "Set up and verify machine SSH first.".into(),
        });
    }
    state.auth.verify_code(&input.code).await?;
    let view = state
        .ci
        .start(state.access.clone(), machine, input.config, input.token)
        .map_err(|message| ApiError::Conflict {
            field: None,
            message,
        })?;
    Ok((StatusCode::ACCEPTED, Json(view)))
}

pub(super) async fn disable(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    id: Result<Path<i64>, PathRejection>,
) -> ApiResult<Json<View>> {
    caller.device()?;
    let machine = state.machine(id).await?;
    Ok(Json(state.ci.stop(machine.id, false)))
}

pub(super) async fn revoke(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    id: Result<Path<i64>, PathRejection>,
    input: Result<Json<Revoke>, JsonRejection>,
) -> ApiResult<Json<View>> {
    caller.device()?;
    let Json(input) = input.map_err(|_| ApiError::BadRequest {
        status: StatusCode::BAD_REQUEST,
        message: "Invalid runner revocation.".into(),
    })?;
    let machine = state.machine(id).await?;
    if !state.ci.active(machine.id) {
        return Ok(Json(state.ci.view(machine.id)));
    }
    state.auth.verify_code(&input.code).await?;
    Ok(Json(state.ci.stop(machine.id, true)))
}
