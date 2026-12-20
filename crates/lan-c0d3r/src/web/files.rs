//! Bounded SFTP operations over a verified machine connection. Paths are relative
//! to the SSH home (browse only) or the current pane of an exact tmux session.
use super::api::{ApiError, ApiResult, AppState};
use crate::{access::AccessError, tmux};
use axum::{
    Json,
    extract::{
        Path, State,
        rejection::{JsonRejection, PathRejection},
    },
    http::StatusCode,
};
use russh_sftp::{
    client::{RawSftpSession as Sftp, error::Error},
    protocol::{FileAttributes, OpenFlags, StatusCode as Code},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;

const LIMIT: usize = 256 * 1024;
const CHUNK: usize = 32768;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    session: Option<String>,
    path: String,
    root: Option<String>,
    save: Option<Save>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Save {
    text: String,
    revision: String,
}

fn invalid(message: &str) -> ApiError {
    ApiError::BadRequest {
        status: StatusCode::BAD_REQUEST,
        message: message.into(),
    }
}

fn conflict() -> ApiError {
    ApiError::Conflict {
        message: "The file or working directory changed. Copy your edits before reopening.".into(),
        field: None,
    }
}

impl From<Error> for ApiError {
    fn from(error: Error) -> Self {
        match error {
            Error::Status(s) if s.status_code == Code::NoSuchFile => Self::NotFound,
            Error::Status(s) if s.status_code == Code::PermissionDenied => Self::Coded {
                status: StatusCode::FORBIDDEN,
                code: "file_denied",
                message: "Permission denied by the remote machine.".into(),
            },
            _ => Self::BadGateway(
                "SFTP operation failed. Check the file on the machine before retrying.".into(),
            ),
        }
    }
}

fn allowed(name: &str) -> bool {
    !matches!(
        name,
        "" | "."
            | ".."
            | ".ssh"
            | ".gnupg"
            | ".aws"
            | ".claude.json"
            | ".claude"
            | ".codex"
            | ".gemini"
            | ".config"
            | ".kube"
            | ".docker"
            | ".git"
            | ".netrc"
            | ".npmrc"
            | ".env"
    ) && !name.contains('/')
        && !name.contains(char::is_control)
}

fn validate(req: &Request) -> ApiResult<()> {
    if req
        .session
        .as_deref()
        .is_some_and(|s| !tmux::is_valid_name(s))
        || req.path.len() > 4096
        || req.path.split('/').count() > 64
        || (!req.path.is_empty() && !req.path.split('/').all(allowed))
    {
        return Err(invalid("Invalid or restricted path."));
    }
    if let Some(save) = &req.save
        && (req.session.is_none()
            || req.root.is_none()
            || req.path.is_empty()
            || save.text.len() > LIMIT
            || save.text.contains('\0'))
    {
        return Err(invalid(
            "Only existing session text files up to 256 KiB can be saved.",
        ));
    }
    Ok(())
}

pub async fn handle(
    State(state): State<AppState>,
    id: Result<Path<i64>, PathRejection>,
    body: Result<Json<Request>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(req) = body?;
    validate(&req)?;
    let machine = state.machine(id).await?;
    let ssh = state.access.session(&machine).await?;
    let result = tokio::time::timeout(Duration::from_secs(30), async {
        // Serialize competing saves from gateway clients before checking revisions.
        let _guard = if req.save.is_some() {
            Some(state.access.lock(machine.id).await)
        } else {
            None
        };
        let cwd = if let Some(name) = &req.session {
            let bin = state.access.tmux_path(&machine).await?;
            tmux::working_directory(&ssh, &bin, name).await?
        } else {
            ".".into()
        };
        let client = ssh.sftp().await.map_err(AccessError::Ssh)?;
        access(&client, &cwd, req).await
    })
    .await;
    ssh.close().await;
    result
        .map_err(|_| {
            ApiError::BadGateway("SFTP timed out. Check the remote file before retrying.".into())
        })?
        .map(Json)
}

fn kind(attrs: &FileAttributes) -> u32 {
    attrs.permissions.unwrap_or_default() & 0o170000
}
async fn canonical(client: &Sftp, path: &str) -> ApiResult<String> {
    Ok(client
        .realpath(path)
        .await?
        .files
        .into_iter()
        .next()
        .ok_or(ApiError::NotFound)?
        .filename)
}

async fn access(client: &Sftp, cwd: &str, req: Request) -> ApiResult<Value> {
    let root = canonical(client, cwd).await?;
    if !root.starts_with('/') || root == "/" || !root[1..].split('/').all(allowed) {
        return Err(invalid("Choose a non-restricted working folder."));
    }
    if req.root.as_ref().is_some_and(|old| old != &root) {
        return Err(conflict());
    }
    let mut path = root.clone();
    let mut mode = 0o040000;
    for name in req.path.split('/').filter(|s| !s.is_empty()) {
        path.push('/');
        path.push_str(name);
        mode = kind(&client.lstat(&path).await?.attrs);
        if !matches!(mode, 0o040000 | 0o100000) {
            return Err(invalid("Links and special files cannot be opened."));
        }
    }
    if canonical(client, &path).await? != path {
        return Err(conflict());
    }
    if mode == 0o040000 && req.save.is_none() {
        let handle = client.opendir(path).await?.handle;
        let mut entries = Vec::new();
        loop {
            match client.readdir(&handle).await {
                Err(Error::Status(s)) if s.status_code == Code::Eof => break,
                Ok(batch) => {
                    for file in batch.files {
                        let mode = kind(&file.attrs);
                        if allowed(&file.filename) && matches!(mode, 0o040000 | 0o100000) {
                            entries.push(json!({"name":file.filename,"directory":mode==0o040000}));
                            if entries.len() > 2000 {
                                return Err(invalid("Folder exceeds 2,000 entries."));
                            }
                        }
                    }
                }
                Err(e) => return Err(e.into()),
            }
        }
        client.close(handle).await?;
        return Ok(json!({"root":root,"entries":entries}));
    }
    if mode != 0o100000 {
        return Err(invalid("Select an existing text file."));
    }
    let mut flags = OpenFlags::READ;
    if req.save.is_some() {
        flags |= OpenFlags::WRITE;
    }
    // Never use CREATE or TRUNCATE. Check and update the very same open handle.
    let handle = client
        .open(&path, flags, FileAttributes::empty())
        .await?
        .handle;
    let attrs = client.fstat(&handle).await?.attrs;
    if kind(&attrs) != 0o100000
        || attrs.size.is_none_or(|n| n > LIMIT as u64)
        || canonical(client, &path).await? != path
    {
        return Err(invalid("Only regular files up to 256 KiB can be opened."));
    }
    let mut bytes = Vec::new();
    loop {
        match client.read(&handle, bytes.len() as u64, CHUNK as u32).await {
            Err(Error::Status(s)) if s.status_code == Code::Eof => break,
            Ok(data) if !data.data.is_empty() && bytes.len() + data.data.len() <= LIMIT => {
                bytes.extend(data.data)
            }
            Ok(_) => return Err(invalid("File too large or unreadable.")),
            Err(e) => return Err(e.into()),
        }
    }
    if Some(bytes.len() as u64) != attrs.size {
        return Err(conflict());
    }
    if bytes.contains(&0) {
        return Err(invalid("Binary files cannot be opened."));
    }
    let mut text =
        String::from_utf8(bytes).map_err(|_| invalid("Only UTF-8 text files are supported."))?;
    let revision = |content: &str| crate::auth::sha256_hex(content.as_bytes());
    if let Some(save) = req.save {
        if save.revision != revision(&text) {
            return Err(conflict());
        }
        for (index, data) in save.text.as_bytes().chunks(CHUNK).enumerate() {
            client
                .write(&handle, (index * CHUNK) as u64, data.to_vec())
                .await?;
        }
        if save.text.len() < text.len() {
            let mut size = FileAttributes::empty();
            size.size = Some(save.text.len() as u64);
            client.fsetstat(&handle, size).await?;
        }
        text = save.text;
    }
    client.close(handle).await?;
    Ok(json!({"root":root,"text":text,"revision":revision(&text)}))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request(path: &str) -> Request {
        Request {
            session: Some("sh-main".into()),
            path: path.into(),
            root: None,
            save: None,
        }
    }

    #[test]
    fn restrict_paths_and_writes() {
        for path in [
            "../file",
            "dir/../x",
            "/root",
            "./file",
            "x//y",
            "x/.ssh/id",
            "x\n",
            "x/.git/config",
        ] {
            assert!(validate(&request(path)).is_err());
        }
        let mut req = request("src/a b.rs");
        assert!(validate(&req).is_ok());
        req.save = Some(Save {
            text: "hello".into(),
            revision: "old".into(),
        });
        assert!(validate(&req).is_err());
        req.root = Some("/work".into());
        assert!(validate(&req).is_ok());
        req.session = None;
        assert!(validate(&req).is_err());
        req.session = Some("bad:name".into());
        assert!(validate(&req).is_err());
    }
}
