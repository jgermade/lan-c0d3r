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
            | ".opencode"
            | ".copilot"
            | ".gemini"
            | ".config"
            | ".kube"
            | ".docker"
            | ".git"
            | ".netrc"
            | ".npmrc"
            | ".env"
    ) && !name.starts_with(".lc-save-")
        && !name.contains('/')
        && !name.contains(char::is_control)
}

// OpenCode stores provider credentials and session history below XDG share/state
// directories (including legacy auth.json and the newer SQLite database).
// Preserve ordinary project directories named opencode.
fn opencode_private_path(path: &str, windows: bool) -> bool {
    let path = if windows {
        path.to_ascii_lowercase()
    } else {
        path.to_owned()
    };
    let components: Vec<_> = path.split('/').collect();
    components
        .windows(2)
        .any(|pair| matches!(pair[0], "share" | "state") && pair[1] == "opencode")
}

// Windows paths are case insensitive, support alternate streams and have
// legacy device names and short aliases. Never treat these as Unix names.
fn windows_component(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let stem = lower.split('.').next().unwrap_or("").trim_end();
    allowed(&lower)
        && !name.contains(['\\', ':', '~'])
        && !name.ends_with([' ', '.'])
        && !matches!(stem, "con" | "prn" | "aux" | "nul" | "conin$" | "conout$")
        && !stem
            .strip_prefix("com")
            .or_else(|| stem.strip_prefix("lpt"))
            .is_some_and(|s| {
                matches!(
                    s,
                    "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
}

fn windows_root(root: &str) -> bool {
    let bytes = root.as_bytes();
    bytes.len() > 4
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && bytes[2..4] == *b":/"
        && root[4..].split('/').all(windows_component)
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
    let windows = state
        .db
        .capabilities(machine.id)
        .await?
        .is_some_and(|d| d.capabilities.os == "windows");
    if windows
        && (req.session.is_some()
            || (!req.path.is_empty() && !req.path.split('/').all(windows_component)))
    {
        return Err(invalid(
            "Windows file browsing requires a safe, read-only path.",
        ));
    }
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
        let client = ssh
            .sftp(req.save.is_some())
            .await
            .map_err(AccessError::Ssh)?;
        access(&client, &cwd, req, windows).await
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

async fn access(client: &Sftp, cwd: &str, req: Request, windows: bool) -> ApiResult<Value> {
    let root = canonical(client, cwd).await?;
    let looks_windows = root.as_bytes().get(2) == Some(&b':') && root.starts_with('/');
    if (looks_windows && !windows)
        || (windows && !windows_root(&root))
        || !root.starts_with('/')
        || root == "/"
        || !root[1..].split('/').all(allowed)
        || opencode_private_path(&root, windows)
    {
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
        if opencode_private_path(&path, windows) {
            return Err(invalid("Invalid or restricted path."));
        }
        mode = kind(&client.lstat(&path).await?.attrs);
        if !matches!(mode, 0o040000 | 0o100000) {
            return Err(invalid("Links and special files cannot be opened."));
        }
    }
    if canonical(client, &path).await? != path {
        return Err(conflict());
    }
    if mode == 0o040000 && req.save.is_none() {
        let handle = client.opendir(&path).await?.handle;
        let mut entries = Vec::new();
        loop {
            match client.readdir(&handle).await {
                Err(Error::Status(s)) if s.status_code == Code::Eof => break,
                Ok(batch) => {
                    for file in batch.files {
                        let mode = kind(&file.attrs);
                        if (!windows || windows_component(&file.filename))
                            && allowed(&file.filename)
                            && !opencode_private_path(&format!("{path}/{}", file.filename), windows)
                            && matches!(mode, 0o040000 | 0o100000)
                        {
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
    // Require write access to the original without modifying it.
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
    let bytes = read_bytes(client, &handle, attrs.size).await?;
    client.close(handle).await?;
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
        replace(client, &path, &attrs, &save).await?;
        text = save.text;
    }
    Ok(json!({"root":root,"text":text,"revision":revision(&text)}))
}

async fn read_bytes(client: &Sftp, handle: &str, size: Option<u64>) -> ApiResult<Vec<u8>> {
    let mut bytes = Vec::new();
    loop {
        match client.read(handle, bytes.len() as u64, CHUNK as u32).await {
            Err(Error::Status(s)) if s.status_code == Code::Eof => break,
            Ok(data) if !data.data.is_empty() && bytes.len() + data.data.len() <= LIMIT => {
                bytes.extend(data.data)
            }
            Ok(_) => return Err(invalid("File too large or unreadable.")),
            Err(e) => return Err(e.into()),
        }
    }
    if Some(bytes.len() as u64) != size {
        return Err(conflict());
    }
    Ok(bytes)
}

// SFTP v3 RENAME cannot replace an existing file. OpenSSH's POSIX extension
// takes two length-prefixed paths and commits the replacement in one operation.
async fn replace(
    client: &Sftp,
    path: &str,
    original: &FileAttributes,
    save: &Save,
) -> ApiResult<()> {
    use russh_sftp::protocol::Packet;
    let parent = path.rsplit_once('/').ok_or_else(conflict)?.0;
    let temp = format!("{parent}/.lc-save-{}", crate::auth::random_hex(16));
    let mut attrs = FileAttributes::empty();
    attrs.permissions = Some(0o600);
    let handle = client
        .open(
            &temp,
            OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE,
            attrs,
        )
        .await?
        .handle;
    let result = async {
        let fresh = client.fstat(&handle).await?.attrs;
        if original.uid != fresh.uid
            || original.gid != fresh.gid
            || original.permissions.unwrap_or_default() & 0o7000 != 0
        {
            return Err(invalid(
                "Cannot safely preserve ownership or special permissions.",
            ));
        }
        for (index, data) in save.text.as_bytes().chunks(CHUNK).enumerate() {
            client
                .write(&handle, (index * CHUNK) as u64, data.to_vec())
                .await?;
        }
        let mut mode = FileAttributes::empty();
        mode.permissions = original.permissions.map(|p| p & 0o777);
        client.fsetstat(&handle, mode).await?;
        client.close(handle).await?;
        let current = client.lstat(path).await?.attrs;
        if current.permissions != original.permissions
            || current.uid != original.uid
            || current.gid != original.gid
            || current.size != original.size
            || canonical(client, path).await? != path
        {
            return Err(conflict());
        }
        let check = client
            .open(path, OpenFlags::READ, FileAttributes::empty())
            .await?
            .handle;
        let bytes = read_bytes(client, &check, current.size).await?;
        client.close(check).await?;
        if crate::auth::sha256_hex(&bytes) != save.revision {
            return Err(conflict());
        }
        let mut data = Vec::new();
        for name in [temp.as_str(), path] {
            data.extend_from_slice(&(name.len() as u32).to_be_bytes());
            data.extend_from_slice(name.as_bytes());
        }
        match client.extended("posix-rename@openssh.com", data).await? {
            Packet::Status(status) if status.status_code == Code::Ok => Ok(()),
            _ => Err(ApiError::BadGateway("Atomic replacement failed.".into())),
        }
    }
    .await;
    if result.is_err() {
        let _ = client.remove(temp).await;
    }
    result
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
    fn windows_paths_are_not_posix_paths() {
        assert!(windows_root("/C:/Users/Alice"));
        assert!(!windows_root("/C:/"));
        assert!(!windows_root("//server/share"));
        for bad in [
            r"..\admin",
            "file:stream",
            "CON.txt",
            "com3",
            ".Ssh",
            ".env.",
            ".git ",
            "SSH~1",
            "D:",
        ] {
            assert!(!windows_component(bad), "{bad}");
        }
        assert!(windows_component("company.txt"));
    }

    #[test]
    fn restrict_opencode_credentials_without_hiding_project_names() {
        assert!(opencode_private_path(
            "/home/coder/.local/share/opencode",
            false
        ));
        assert!(opencode_private_path(
            "/home/coder/.local/state/opencode/service.json",
            false
        ));
        assert!(opencode_private_path(
            "/C:/Users/Coder/.LOCAL/SHARE/OpenCode/auth.json",
            true
        ));
        assert!(!opencode_private_path(
            "/home/coder/projects/opencode",
            false
        ));
        assert!(!allowed(".opencode"));
    }

    #[test]
    fn restrict_copilot_credentials_without_hiding_project_names() {
        // Without a keychain, Copilot CLI keeps its token there in plain text.
        assert!(!allowed(".copilot"));
        assert!(!windows_component(".Copilot"));
        assert!(allowed("copilot"));
        assert!(allowed(".github"));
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
