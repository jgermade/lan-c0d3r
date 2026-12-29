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

/// The machine and session a path names. A name lan-c0d3r would not make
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
    Ok(Json(read_sessions(&state, &machine).await?))
}

pub(super) async fn read_sessions(
    state: &AppState,
    machine: &Machine,
) -> ApiResult<Vec<TmuxSession>> {
    let tmux = state.access.tmux_path(machine).await?;
    let session = state.access.session(machine).await?;
    let result = tmux::list(&session, &tmux).await;
    session.close().await;
    Ok(result?)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewSessionInput {
    name: String,
    /// An agent profile's id; none for the user's shell.
    #[serde(default)]
    profile: Option<i64>,
    /// Where it starts: the profile's folder, or `~/c0d3r`, when not given.
    #[serde(default)]
    folder: Option<String>,
    /// Override `--remote-control` for profiles that support it; omits to use the profile's default.
    #[serde(default)]
    remote_control: Option<bool>,
    /// Start from an earlier conversation, for the agents that can.
    #[serde(default)]
    resume: bool,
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
    let profile = if input.resume {
        let resumed = profile.as_ref().and_then(agents::with_conversation_choice);
        Some(resumed.ok_or_else(|| {
            ApiError::Invalid(FieldError {
                field: "resume",
                message: "this profile cannot start from an earlier conversation".into(),
            })
        })?)
    } else {
        profile
    };
    let folder = input
        .folder
        .filter(|folder| !folder.trim().is_empty())
        .or_else(|| profile.as_ref().map(|profile| profile.folder.clone()))
        .unwrap_or_else(|| crate::agents::DEFAULT_FOLDER.into());
    let folder = agents::check_folder(&folder).map_err(ApiError::Invalid)?;

    let (tmux, capabilities) = state.access.tmux_and_capabilities(&machine).await?;
    let (profile, session_id) = match profile {
        Some(profile) => {
            let profile = match input.remote_control {
                Some(enabled) if agents::supports_remote_control(&profile) => {
                    agents::with_remote_control(&profile, enabled)
                }
                _ => profile,
            };
            let candidate = agents::new_uuid();
            let (updated, attached) = agents::with_initial_session_id(&profile, &candidate);
            (Some(updated), attached.then_some(candidate))
        }
        None => (None, None),
    };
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
            session_id: session_id.as_deref(),
        },
        _ => NewSession {
            env: &shell_env,
            agent: None,
            session_id: None,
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteControlInput {
    enabled: bool,
}

/// Restarts a session's agent pane with or without `--remote-control`.
pub async fn remote_control(
    State(state): State<AppState>,
    path: Result<Path<(i64, String)>, PathRejection>,
    input: Result<Json<RemoteControlInput>, JsonRejection>,
) -> ApiResult<Json<TmuxSession>> {
    let (machine, name) = named(&state, path).await?;
    let Json(input) = input?;
    let (tmux, capabilities) = state.access.tmux_and_capabilities(&machine).await?;
    let session = state.access.session(&machine).await?;
    let existing = async {
        let list = tmux::list(&session, &tmux).await?;
        list.into_iter()
            .find(|item| item.name == name)
            .ok_or(TmuxError::NotFound)
    }
    .await;
    let existing = match existing {
        Ok(found) => found,
        Err(error) => {
            session.close().await;
            return Err(error.into());
        }
    };
    let Some(profile_id) = existing.profile else {
        session.close().await;
        return Err(ApiError::Coded {
            status: StatusCode::BAD_REQUEST,
            code: "unsupported",
            message: "shell sessions do not support Remote Control".into(),
        });
    };
    let profile = match state.db.get_profile(profile_id).await {
        Ok(Some(profile)) => profile,
        Ok(None) => {
            session.close().await;
            return Err(ApiError::Coded {
                status: StatusCode::BAD_REQUEST,
                code: "unsupported",
                message: "the session's profile no longer exists".into(),
            });
        }
        Err(error) => {
            session.close().await;
            return Err(error.into());
        }
    };
    if !agents::supports_remote_control(&profile) {
        session.close().await;
        return Err(ApiError::Coded {
            status: StatusCode::BAD_REQUEST,
            code: "unsupported",
            message: "this profile does not support Remote Control".into(),
        });
    }
    let updated_profile = agents::with_resume(
        &agents::with_remote_control(&profile, input.enabled),
        existing.session_id.as_deref(),
    );
    let launch = match agents::launch(&updated_profile, &machine.name, &name, &capabilities) {
        Ok(launch) => launch,
        Err(error @ LaunchError::NotFound(_)) => {
            session.close().await;
            return Err(ApiError::Coded {
                status: StatusCode::BAD_REQUEST,
                code: "unsupported",
                message: error.to_string(),
            });
        }
    };
    let result = async {
        tmux::relaunch(&session, &tmux, &name, &launch).await?;
        tmux::list(&session, &tmux).await
    }
    .await;
    session.close().await;
    let updated = result?
        .into_iter()
        .find(|item| item.name == name)
        .ok_or(TmuxError::NotFound)?;
    tracing::info!(
        machine = machine.name,
        session = name,
        remote_control = input.enabled,
        "tmux session remote control updated"
    );
    Ok(Json(updated))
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

/// Query the signed-in Codex CLI over stdio without starting a conversation.
pub async fn codex_usage(
    State(state): State<AppState>,
    id: Result<Path<i64>, PathRejection>,
) -> ApiResult<Json<agents::AgentUsage>> {
    let machine = state.machine(id).await?;
    let (_, capabilities) = state.access.tmux_and_capabilities(&machine).await?;
    let codex = capabilities.tools.codex.ok_or_else(|| ApiError::Coded {
        status: StatusCode::NOT_FOUND,
        code: "not_installed",
        message: "Codex CLI is not installed on this machine".into(),
    })?;
    let command = crate::remote::RemoteCommand::found_program(&codex.path)
        .map_err(|error| ApiError::Coded {
            status: StatusCode::BAD_GATEWAY,
            code: "remote_command",
            message: error.to_string(),
        })?
        .flag("app-server");
    const REQUEST: &[u8] = br#"{"method":"initialize","id":1,"params":{"clientInfo":{"name":"lan-c0d3r","version":"1.0.0"}}}
{"method":"initialized","params":{}}
{"method":"account/rateLimits/read","id":2,"params":null}
"#;
    let session = state.access.session(&machine).await?;
    let reply = session.json_reply(&command, REQUEST, 2).await;
    session.close().await;
    let reply = reply.map_err(AccessError::Ssh)?;
    Ok(Json(agents::codex_usage(&reply["result"]["rateLimits"])))
}

/// Account quota usage for Antigravity CLI on a machine (`agy usage --json`).
pub async fn usage(
    State(state): State<AppState>,
    id: Result<Path<i64>, PathRejection>,
) -> ApiResult<Json<agents::AgentUsage>> {
    let machine = state.machine(id).await?;
    let (_, capabilities) = state.access.tmux_and_capabilities(&machine).await?;
    let Some(agy) = capabilities.tools.agy else {
        return Err(ApiError::Coded {
            status: StatusCode::NOT_FOUND,
            code: "not_installed",
            message: "Antigravity CLI is not installed on this machine".into(),
        });
    };
    let command = crate::remote::RemoteCommand::found_program(&agy.path)
        .map_err(|error| ApiError::Coded {
            status: StatusCode::BAD_GATEWAY,
            code: "remote_command",
            message: error.to_string(),
        })?
        .flag("usage")
        .flag("--json");
    let session = state.access.session(&machine).await?;
    let output = session
        .exec(&command, None, std::time::Duration::from_secs(20))
        .await;
    session.close().await;
    let output = output.map_err(AccessError::Ssh)?;
    if !output.success() {
        let detail = output.stderr_summary();
        return Err(ApiError::Coded {
            status: StatusCode::BAD_GATEWAY,
            code: "remote_command",
            message: if detail.is_empty() {
                "agy usage failed".into()
            } else {
                detail
            },
        });
    }
    let parsed =
        agents::parse_agy_usage(&output.stdout_text()).map_err(|message| ApiError::Coded {
            status: StatusCode::BAD_GATEWAY,
            code: "remote_command",
            message,
        })?;
    Ok(Json(parsed))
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
