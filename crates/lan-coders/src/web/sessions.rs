//! The tmux sessions of a machine: `/api/machines/{id}/sessions`. A session
//! runs the SSH user's shell, or an agent profile.
//!
//! Each request opens its own SSH connection and closes it when done.

use axum::Json;
use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};

use super::api::{ApiError, ApiResult, AppState};
use crate::access::AccessError;
use crate::agents::{self, LaunchError};
use crate::machines::{FieldError, Machine};
use crate::tmux::{self, NewSession, TmuxError, TmuxSession};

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
            TmuxError::NoFolder(message) => ApiError::Invalid(FieldError {
                field: "folder",
                message,
            }),
            TmuxError::StillRunning => ApiError::Coded {
                status: StatusCode::CONFLICT,
                code: "still_running",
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
pub struct NewSessionInput {
    name: String,
    /// An agent profile's id; none for the user's shell.
    #[serde(default)]
    profile: Option<i64>,
    /// Where it starts: the profile's folder, or `~`, when not given.
    #[serde(default)]
    folder: Option<String>,
}

/// Starts a detached session running the SSH user's shell, or an agent.
pub async fn create(
    State(state): State<AppState>,
    id: Result<Path<i64>, PathRejection>,
    input: Result<Json<NewSessionInput>, JsonRejection>,
) -> ApiResult<(StatusCode, Json<TmuxSession>)> {
    let machine = state.machine(id).await?;
    let Json(input) = input?;
    let name = input.name;
    if !tmux::is_valid_name(&name) {
        return Err(ApiError::Invalid(FieldError {
            field: "name",
            message: NAME_RULE.into(),
        }));
    }
    let profile = match input.profile {
        Some(id) => Some(state.db.get_profile(id).await?.ok_or_else(|| {
            ApiError::Invalid(FieldError {
                field: "profile",
                message: "there is no such profile".into(),
            })
        })?),
        None => None,
    };
    let folder = input
        .folder
        .filter(|folder| !folder.trim().is_empty())
        .or_else(|| profile.as_ref().map(|profile| profile.folder.clone()))
        .unwrap_or_else(|| "~".into());
    let folder = agents::check_folder(&folder).map_err(ApiError::Invalid)?;

    let (tmux, capabilities) = state.access.tmux_and_capabilities(&machine).await?;
    let launch = match &profile {
        Some(profile) => Some(
            agents::launch(profile, &machine.name, &name, &capabilities).map_err(
                |error @ LaunchError::NotFound(_)| {
                    ApiError::Invalid(FieldError {
                        field: "profile",
                        message: error.to_string(),
                    })
                },
            )?,
        ),
        None => None,
    };
    let shell_env: Vec<String> = capabilities
        .locale
        .iter()
        .map(|locale| format!("LANG={locale}"))
        .collect();
    let new = match (&profile, &launch) {
        (Some(profile), Some(launch)) => NewSession {
            env: &launch.env,
            agent: Some((profile.id, launch)),
        },
        _ => NewSession {
            env: &shell_env,
            agent: None,
        },
    };

    let session = state.access.session(&machine).await?;
    let result = async {
        tmux::create(&session, &tmux, &name, &folder, &new).await?;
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
        profile = profile.as_ref().map(|profile| profile.name.as_str()),
        keep_awake = created.keep_awake,
        "tmux session created"
    );
    Ok((StatusCode::CREATED, Json(created)))
}

/// Runs an exited agent's command again.
pub async fn restart(
    State(state): State<AppState>,
    path: Result<Path<(i64, String)>, PathRejection>,
) -> ApiResult<StatusCode> {
    let (machine, name) = named(&state, path).await?;
    let tmux = state.access.tmux_path(&machine).await?;
    let session = state.access.session(&machine).await?;
    let result = tmux::respawn(&session, &tmux, &name).await;
    session.close().await;
    result?;
    tracing::info!(
        machine = machine.name,
        session = name,
        "tmux session restarted"
    );
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
pub struct Links {
    /// `http` and `https` URLs in the session's recent output, the latest
    /// first.
    links: Vec<String>,
}

/// The links in a session's recent output: sign-in and Remote Control URLs,
/// whole even when the terminal wrapped them.
pub async fn links(
    State(state): State<AppState>,
    path: Result<Path<(i64, String)>, PathRejection>,
) -> ApiResult<Json<Links>> {
    let (machine, name) = named(&state, path).await?;
    let tmux = state.access.tmux_path(&machine).await?;
    let session = state.access.session(&machine).await?;
    let result = tmux::links(&session, &tmux, &name).await;
    session.close().await;
    Ok(Json(Links { links: result? }))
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
