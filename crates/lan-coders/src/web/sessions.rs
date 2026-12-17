//! The tmux sessions of a machine: `/api/machines/{id}/sessions`.
//!
//! Each request opens its own SSH connection and closes it when done.

use axum::Json;
use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;

use super::api::{ApiError, ApiResult, AppState};
use crate::access::AccessError;
use crate::machines::{FieldError, Machine};
use crate::tmux::{self, TmuxError, TmuxSession};

pub const NAME_RULE: &str =
    "a session name is a letter or digit, then up to 39 letters, digits, `_` or `-`";

impl From<TmuxError> for ApiError {
    fn from(error: TmuxError) -> Self {
        match error {
            TmuxError::Ssh(error) => AccessError::Ssh(error).into(),
            TmuxError::Exists => ApiError::Conflict {
                message: error.to_string(),
                field: Some("name"),
            },
            TmuxError::NotFound => ApiError::Coded {
                status: StatusCode::NOT_FOUND,
                code: "no_session",
                message: error.to_string(),
            },
            TmuxError::Failed(message) => ApiError::Coded {
                status: StatusCode::BAD_GATEWAY,
                code: "remote_command",
                message: format!("tmux: {message}"),
            },
        }
    }
}

/// The machine and session a path names. A name lan-coders would not make
/// cannot name a session it can reach, so it is not found.
pub async fn named(
    state: &AppState,
    path: Result<Path<(i64, String)>, PathRejection>,
) -> ApiResult<(Machine, String)> {
    let Path((id, name)) = path?;
    if !tmux::is_valid_name(&name) {
        return Err(ApiError::NotFound);
    }
    let machine = state.db.get_machine(id).await?.ok_or(ApiError::NotFound)?;
    Ok((machine, name))
}

pub async fn list(
    State(state): State<AppState>,
    id: Result<Path<i64>, PathRejection>,
) -> ApiResult<Json<Vec<TmuxSession>>> {
    let machine = state.machine(id).await?;
    let tmux = state.access.tmux_path(&machine).await?;
    let session = state.access.session(&machine).await?;
    let result = tmux::list(&session, &tmux).await;
    session.close().await;
    Ok(Json(result?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewSession {
    name: String,
}

/// Starts a detached session running the SSH user's shell.
pub async fn create(
    State(state): State<AppState>,
    id: Result<Path<i64>, PathRejection>,
    input: Result<Json<NewSession>, JsonRejection>,
) -> ApiResult<(StatusCode, Json<TmuxSession>)> {
    let machine = state.machine(id).await?;
    let Json(NewSession { name }) = input?;
    if !tmux::is_valid_name(&name) {
        return Err(ApiError::Invalid(FieldError {
            field: "name",
            message: NAME_RULE.into(),
        }));
    }
    let tmux = state.access.tmux_path(&machine).await?;
    let session = state.access.session(&machine).await?;
    let result = async {
        tmux::create(&session, &tmux, &name).await?;
        tmux::list(&session, &tmux).await
    }
    .await;
    session.close().await;
    let created = result?
        .into_iter()
        .find(|session| session.name == name)
        .ok_or_else(|| ApiError::Coded {
            status: StatusCode::BAD_GATEWAY,
            code: "session_ended",
            message: "the session ended as soon as it started: check the login shell of the \
                      machine's SSH user"
                .into(),
        })?;
    tracing::info!(
        machine = machine.name,
        session = created.name,
        "tmux session created"
    );
    Ok((StatusCode::CREATED, Json(created)))
}

/// Ends a session and everything running in it.
pub async fn kill(
    State(state): State<AppState>,
    path: Result<Path<(i64, String)>, PathRejection>,
) -> ApiResult<StatusCode> {
    let (machine, name) = named(&state, path).await?;
    let tmux = state.access.tmux_path(&machine).await?;
    let session = state.access.session(&machine).await?;
    let result = tmux::kill(&session, &tmux, &name).await;
    session.close().await;
    result?;
    tracing::info!(
        machine = machine.name,
        session = name,
        "tmux session killed"
    );
    Ok(StatusCode::NO_CONTENT)
}
