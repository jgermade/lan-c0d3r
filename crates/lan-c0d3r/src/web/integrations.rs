//! All connection changes require an authenticated device and fresh TOTP at
//! start. The return is an ordinary SPA navigation: its JS posts the
//! device-bound, one-use state with the same-origin cookie. Do not weaken the
//! Strict cookie or make a credential-mutating callback public.
use super::{
    api::{ApiError, ApiResult, AppState},
    auth::Caller,
};
use crate::ci::{
    Provider,
    integrations::{ConnectionView, Finish, RepositoryView, Start},
};
use axum::{
    Json,
    extract::{Extension, Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode, header},
};
use serde::Deserialize;
use serde_json::{Value, json};
fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::BadRequest {
        status: StatusCode::UNPROCESSABLE_ENTITY,
        message: message.into(),
    }
}
fn input<T>(value: Result<Json<T>, JsonRejection>) -> ApiResult<T> {
    value
        .map(|Json(x)| x)
        .map_err(|_| invalid("Invalid integration request."))
}
fn origin(headers: &HeaderMap) -> ApiResult<&str> {
    headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| invalid("Missing return origin."))
}
fn provider(raw: &str) -> ApiResult<Provider> {
    match raw {
        "github" => Ok(Provider::Github),
        "gitlab" => Ok(Provider::Gitlab),
        "gitea" => Ok(Provider::Gitea),
        "forgejo" => Ok(Provider::Forgejo),
        _ => Err(invalid("Unknown provider.")),
    }
}
fn idle(state: &AppState) -> ApiResult<()> {
    if state.ci.any_active() {
        return Err(ApiError::Conflict {
            field: None,
            message: "Drain or revoke active CI runners before changing application credentials."
                .into(),
        });
    }
    Ok(())
}
pub(super) async fn list(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> ApiResult<Json<Vec<ConnectionView>>> {
    caller.device()?;
    Ok(Json(state.integrations.views().await.map_err(invalid)?))
}
pub(super) async fn start(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    body: Result<Json<Start>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let device = caller.device()?.id;
    let body = input(body)?;
    let _lock = state.ci.operations.lock().await;
    idle(&state)?;
    state.auth.verify_code(&body.code).await?;
    Ok(Json(
        state
            .integrations
            .start(device, origin(&headers)?, body)
            .await
            .map_err(invalid)?,
    ))
}
pub(super) async fn finish(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    body: Result<Json<Finish>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let device = caller.device()?.id;
    let body = input(body)?;
    let _lock = state.ci.operations.lock().await;
    idle(&state)?;
    Ok(Json(
        state
            .integrations
            .finish(device, origin(&headers)?, body)
            .await
            .map_err(invalid)?,
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Disconnect {
    code: String,
}
pub(super) async fn disconnect(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(raw): Path<String>,
    body: Result<Json<Disconnect>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    caller.device()?;
    let body = input(body)?;
    let provider = provider(&raw)?;
    let _lock = state.ci.operations.lock().await;
    idle(&state)?;
    state.auth.verify_code(&body.code).await?;
    state
        .integrations
        .disconnect(provider)
        .await
        .map_err(invalid)?;
    Ok(Json(json!({"connected":false})))
}
pub(super) async fn repositories(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(raw): Path<String>,
) -> ApiResult<Json<Vec<RepositoryView>>> {
    caller.device()?;
    Ok(Json(
        state
            .integrations
            .repositories(provider(&raw)?)
            .await
            .map_err(invalid)?,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ForgejoAudience {
    audience: String,
    code: String,
}
pub(super) async fn forgejo_complete(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    body: Result<Json<ForgejoAudience>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    caller.device()?;
    let body = input(body)?;
    let _lock = state.ci.operations.lock().await;
    idle(&state)?;
    state.auth.verify_code(&body.code).await?;
    state
        .integrations
        .complete_forgejo(body.audience)
        .await
        .map_err(invalid)?;
    Ok(Json(json!({"connected":true})))
}
pub(super) async fn forgejo_metadata(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    Ok(Json(
        state
            .integrations
            .forgejo_public(false)
            .await
            .map_err(|_| invalid("Issuer is not configured."))?,
    ))
}
pub(super) async fn forgejo_keys(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    Ok(Json(
        state
            .integrations
            .forgejo_public(true)
            .await
            .map_err(|_| invalid("Issuer is not configured."))?,
    ))
}
