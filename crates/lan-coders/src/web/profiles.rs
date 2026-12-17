//! Agent profiles: `/api/profiles`.

use axum::Json;
use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{Path, State};
use axum::http::StatusCode;

use super::api::{ApiError, ApiResult, AppState};
use crate::agents::{self, Profile, ProfileError, ProfileInput};

impl From<ProfileError> for ApiError {
    fn from(error: ProfileError) -> Self {
        match error {
            ProfileError::NameTaken => ApiError::Conflict {
                message: error.to_string(),
                field: Some("name"),
            },
            ProfileError::Db(error) => error.into(),
        }
    }
}

async fn found(state: &AppState, id: Result<Path<i64>, PathRejection>) -> ApiResult<Profile> {
    let Path(id) = id?;
    state.db.get_profile(id).await?.ok_or(ApiError::NotFound)
}

pub async fn list(State(state): State<AppState>) -> ApiResult<Json<Vec<Profile>>> {
    Ok(Json(state.db.list_profiles().await?))
}

pub async fn get(
    State(state): State<AppState>,
    id: Result<Path<i64>, PathRejection>,
) -> ApiResult<Json<Profile>> {
    Ok(Json(found(&state, id).await?))
}

pub async fn create(
    State(state): State<AppState>,
    input: Result<Json<ProfileInput>, JsonRejection>,
) -> ApiResult<(StatusCode, Json<Profile>)> {
    let Json(input) = input?;
    let fields = input.validate().map_err(ApiError::Invalid)?;
    let profile = state.db.create_profile(fields).await?;
    tracing::info!(profile = profile.name, "agent profile created");
    Ok((StatusCode::CREATED, Json(profile)))
}

pub async fn update(
    State(state): State<AppState>,
    id: Result<Path<i64>, PathRejection>,
    input: Result<Json<ProfileInput>, JsonRejection>,
) -> ApiResult<Json<Profile>> {
    let Path(id) = id?;
    let Json(input) = input?;
    let fields = input.validate().map_err(ApiError::Invalid)?;
    let profile = state
        .db
        .update_profile(id, fields)
        .await?
        .ok_or(ApiError::NotFound)?;
    tracing::info!(profile = profile.name, "agent profile saved");
    Ok(Json(profile))
}

/// Built-in profiles stay: they can be reset instead.
pub async fn delete(
    State(state): State<AppState>,
    id: Result<Path<i64>, PathRejection>,
) -> ApiResult<StatusCode> {
    let Path(id) = id?;
    match state.db.delete_profile(id).await? {
        None => Err(ApiError::NotFound),
        Some(false) => Err(ApiError::Coded {
            status: StatusCode::CONFLICT,
            code: "builtin_profile",
            message: "a built-in profile cannot be deleted: reset it instead".into(),
        }),
        Some(true) => {
            tracing::info!(profile = id, "agent profile deleted");
            Ok(StatusCode::NO_CONTENT)
        }
    }
}

/// Puts a built-in profile back as this release ships it.
pub async fn reset(
    State(state): State<AppState>,
    id: Result<Path<i64>, PathRejection>,
) -> ApiResult<Json<Profile>> {
    let profile = found(&state, id).await?;
    let fields = profile
        .builtin
        .as_deref()
        .and_then(agents::builtin)
        .ok_or_else(|| ApiError::Coded {
            status: StatusCode::CONFLICT,
            code: "not_builtin",
            message: "only a built-in profile can be reset".into(),
        })?;
    let profile = state
        .db
        .update_profile(profile.id, fields)
        .await?
        .ok_or(ApiError::NotFound)?;
    tracing::info!(profile = profile.name, "agent profile reset");
    Ok(Json(profile))
}
