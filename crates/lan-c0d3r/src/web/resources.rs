//! One read-only sample while the user is looking at a machine.
use super::api::{ApiError, ApiResult, AppState};
use crate::access::AccessError;
use crate::remote::{RemoteCommand, Script};
use axum::Json;
use axum::extract::{Path, State, rejection::PathRejection};
use serde::Serialize;
use std::time::Duration;

#[derive(Default, Serialize)]
pub(super) struct Resources {
    cpu: Option<u8>,
    gpu: Option<u8>,
    memory: Option<u8>,
    disk: Option<u8>,
}

fn parse(text: &str) -> Resources {
    let mut sample = Resources::default();
    for line in text.lines() {
        let Some((key, raw)) = line.split_once(' ') else {
            continue;
        };
        let Ok(value @ 0..=100) = raw.parse::<u8>() else {
            continue;
        };
        match key {
            "cpu" => sample.cpu = Some(value),
            "gpu" => sample.gpu = Some(value),
            "memory" => sample.memory = Some(value),
            "disk" => sample.disk = Some(value),
            _ => {}
        }
    }
    sample
}

pub(super) async fn get(
    State(state): State<AppState>,
    id: Result<Path<i64>, PathRejection>,
) -> ApiResult<Json<Resources>> {
    let machine = state.machine(id).await?;
    let detected = state
        .db
        .capabilities(machine.id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let session = state.access.session(&machine).await?;
    let timeout = Duration::from_secs(8);
    let output = if detected.capabilities.os == "windows" {
        let command = RemoteCommand::windows_powershell(include_str!("resources.ps1"));
        session.exec(&command, None, timeout).await
    } else {
        let script = Script::new(include_str!("resources.sh"), &[]).expect("fixed script");
        session.run_script(&script, timeout).await
    };
    session.close().await;
    let output = output.map_err(AccessError::Ssh)?;
    if !output.success() || output.truncated {
        return Err(ApiError::BadGateway("Resource sample unavailable".into()));
    }
    Ok(Json(parse(&output.stdout_text())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_samples_preserve_zero_and_reject_invalid_values() {
        let sample = parse("cpu 0\r\ngpu 105\nmemory -1\ndisk 100\nother 1\ncpu noisy");
        assert_eq!(sample.cpu, Some(0));
        assert_eq!(sample.gpu, None);
        assert_eq!(sample.memory, None);
        assert_eq!(sample.disk, Some(100));
    }
}
