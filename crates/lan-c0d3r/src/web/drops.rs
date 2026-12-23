//! Explicit binary file staging for a registered machine's session. Separate
//! from the read-only browser and revision-checked editor. The server chooses
//! a fresh directory in the target OS's temporary area; the user never chooses
//! a destination path, and the uploaded content is never executed.
use std::time::Duration;

use axum::{
    Json,
    body::{Body, to_bytes},
    extract::{Path, State, rejection::PathRejection},
    http::{HeaderMap, StatusCode, header},
};
use russh_sftp::{
    client::RawSftpSession,
    protocol::{FileAttributes, OpenFlags},
};
use serde::Serialize;

use super::api::{ApiError, ApiResult, AppState};
use crate::{access::AccessError, remote::RemoteCommand, ssh::Session, tmux};

pub(super) const MAX_BYTES: usize = 32 * 1024 * 1024;
const CHUNK: usize = 32768;
const TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Serialize)]
pub(super) struct Staged {
    path: String,
    size: usize,
}

fn invalid(message: &str) -> ApiError {
    ApiError::BadRequest {
        status: StatusCode::BAD_REQUEST,
        message: message.into(),
    }
}

fn too_large() -> ApiError {
    ApiError::BadRequest {
        status: StatusCode::PAYLOAD_TOO_LARGE,
        message: "Files may be at most 32 MiB.".into(),
    }
}

fn failure() -> ApiError {
    ApiError::BadGateway(
        "Could not stage the file. Check the target's temporary directory before retrying.".into(),
    )
}

/// Keep the filename out of URLs and caches. The browser sends the UTF-8
/// basename in an ASCII percent-encoded header; decode exactly once.
fn request_filename(headers: &HeaderMap) -> ApiResult<String> {
    let encoded = headers
        .get("x-lan-c0d3r-filename")
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty() && s.len() <= 600)
        .ok_or_else(|| invalid("Missing or invalid filename."))?;
    let mut decoded = Vec::new();
    let mut bytes = encoded.bytes();
    while let Some(b) = bytes.next() {
        if b == b'%' {
            let high = bytes.next().and_then(|b| (b as char).to_digit(16));
            let low = bytes.next().and_then(|b| (b as char).to_digit(16));
            match (high, low) {
                (Some(high), Some(low)) => decoded.push((high * 16 + low) as u8),
                _ => return Err(invalid("Invalid filename encoding.")),
            }
        } else {
            decoded.push(b);
        }
    }
    let decoded = String::from_utf8(decoded).map_err(|_| invalid("Invalid filename encoding."))?;
    filename(&decoded)?;
    Ok(decoded)
}

/// Validate one basename for both POSIX and Win32. Preserve ordinary Unicode
/// and spaces, but refuse path separators, ADS, devices, and trailing dots/spaces.
fn filename(name: &str) -> ApiResult<&str> {
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_lowercase();
    let reserved = matches!(
        stem.as_str(),
        "con" | "prn" | "aux" | "nul" | "conin$" | "conout$"
    ) || stem
        .strip_prefix("com")
        .or_else(|| stem.strip_prefix("lpt"))
        .is_some_and(|s| {
            matches!(
                s,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        });
    if name.is_empty() || name.len() > 200 || matches!(name, "." | "..")
        || name.ends_with([' ', '.']) || name.contains(['/', '\\', ':', '<', '>', '"', '|', '?', '*'])
        || name.chars().any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'))
        || reserved
    {
        return Err(invalid("Choose a regular file with a safe filename."));
    }
    Ok(name)
}

fn path_components(path: &str) -> bool {
    !path.chars().any(char::is_control)
        && path.split('/').all(|c| !matches!(c, "." | ".."))
        && !path.contains("//")
        && path.len() <= 4096
}

fn valid_base(path: &str, windows: bool) -> bool {
    let bytes = path.as_bytes();
    path.starts_with('/')
        && !path.ends_with('/')
        && path_components(path)
        && if windows {
            bytes.len() > 4
                && bytes[1].is_ascii_alphabetic()
                && bytes[2..4] == *b":/"
                && !path[4..].contains([':', '\\'])
        } else {
            !path.contains('\\') && bytes.get(2) != Some(&b':')
        }
}

fn win_sftp_path(path: &str) -> ApiResult<String> {
    let native = path.trim_end_matches(['\\', '/']).replace('\\', "/");
    let path = if native.starts_with('/') {
        native
    } else {
        format!("/{native}")
    };
    if !valid_base(&path, true) {
        return Err(invalid(
            "Windows temporary directory is not a local drive path.",
        ));
    }
    Ok(path)
}

async fn canonical(client: &RawSftpSession, path: &str) -> ApiResult<String> {
    client
        .realpath(path)
        .await
        .map_err(|_| failure())?
        .files
        .into_iter()
        .next()
        .map(|file| file.filename)
        .ok_or_else(failure)
}

fn kind(attrs: &FileAttributes) -> u32 {
    attrs.permissions.unwrap_or_default() & 0o170000
}

/// Windows OpenSSH does not enforce POSIX mode bits. Create the fresh
/// directory as the SSH user with an explicit private, inherited ACL before
/// the first byte is uploaded; no existing directory's ACL is changed.
const WINDOWS_TEMP_DIRECTORY: &str = include_str!("../windows-drop-directory.ps1");

async fn private_windows_directory(ssh: &Session) -> ApiResult<String> {
    let command = RemoteCommand::windows_powershell(WINDOWS_TEMP_DIRECTORY);
    let answer = ssh
        .exec(&command, None, Duration::from_secs(8))
        .await
        .map_err(AccessError::Ssh)?;
    if !answer.success() || answer.truncated {
        return Err(failure());
    }
    let dir = win_sftp_path(&String::from_utf8(answer.stdout).map_err(|_| failure())?)?;
    let suffix = dir
        .rsplit('/')
        .next()
        .unwrap_or("")
        .strip_prefix("lan-c0d3r-drop-")
        .unwrap_or("");
    if suffix.len() != 32 || !suffix.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(failure());
    }
    Ok(dir)
}

pub(super) async fn upload(
    State(state): State<AppState>,
    path: Result<Path<(i64, String)>, PathRejection>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Json<Staged>> {
    let name = request_filename(&headers)?;
    let (machine, session_name) = super::sessions::named(&state, path).await?;
    if headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        != Some("application/octet-stream")
    {
        return Err(invalid("Upload a binary file."));
    }
    if headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<usize>().ok())
        .is_some_and(|n| n > MAX_BYTES)
    {
        return Err(too_large());
    }
    // The Pi must never allocate multiple 32 MiB request buffers at once.
    let _permit = state
        .drops
        .clone()
        .try_acquire_owned()
        .map_err(|_| ApiError::BadRequest {
            status: StatusCode::SERVICE_UNAVAILABLE,
            message: "Another file is being uploaded. Try again when it finishes.".into(),
        })?;
    let bytes = tokio::time::timeout(TIMEOUT, to_bytes(body, MAX_BYTES))
        .await
        .map_err(|_| ApiError::BadRequest {
            status: StatusCode::REQUEST_TIMEOUT,
            message: "File upload timed out.".into(),
        })?
        .map_err(|_| too_large())?;
    // Registered target only; the passkey-gated, isolated gateway shell does
    // not use this endpoint. Detect the platform before any remote write.
    let detected = state
        .db
        .capabilities(machine.id)
        .await?
        .ok_or_else(|| invalid("Detect the target before uploading."))?;
    let windows = detected.capabilities.os == "windows";
    if windows
        && (matches!(machine.host.as_str(), "127.0.0.1" | "::1")
            || crate::windows::launcher(&detected.capabilities, &session_name).is_none())
    {
        return Err(ApiError::NotFound);
    }
    let ssh = state.access.session(&machine).await?;
    let result = tokio::time::timeout(TIMEOUT, async {
        if !windows {
            let bin = state.access.tmux_path(&machine).await?;
            if !tmux::exists(&ssh, &bin, &session_name).await? {
                return Err(ApiError::NotFound);
            }
        }
        // Unlike overwriting an existing file, creating an exclusive file in
        // a new directory does not require the POSIX rename extension.
        let client = ssh.sftp(false).await.map_err(AccessError::Ssh)?;
        if windows {
            let dir = private_windows_directory(&ssh).await?;
            stage_in(&client, &dir, &name, &bytes, true).await
        } else {
            stage_unix(&client, &name, &bytes).await
        }
    })
    .await;
    ssh.close().await;
    result.map_err(|_| failure())?.map(Json)
}

async fn stage_unix(client: &RawSftpSession, name: &str, bytes: &[u8]) -> ApiResult<Staged> {
    let base = canonical(client, "/tmp").await?;
    if !valid_base(&base, false)
        || kind(&client.lstat(&base).await.map_err(|_| failure())?.attrs) != 0o040000
    {
        return Err(invalid("The target temporary directory is unavailable."));
    }
    let dir = format!("{base}/lan-c0d3r-drop-{}", crate::auth::random_hex(16));
    let mut attrs = FileAttributes::empty();
    attrs.permissions = Some(0o700);
    // MKDIR must exclusively create a new directory; never reuse an old one.
    client.mkdir(&dir, attrs).await.map_err(|_| failure())?;
    stage_in(client, &dir, name, bytes, false).await
}

/// Only called on a directory created by this request, not on user paths.
async fn stage_in(
    client: &RawSftpSession,
    dir: &str,
    name: &str,
    bytes: &[u8],
    windows: bool,
) -> ApiResult<Staged> {
    let mut created_file = false;
    let path = format!("{dir}/{name}");
    let result = async {
        let directory = client.lstat(dir).await.map_err(|_| failure())?.attrs;
        if kind(&directory) != 0o040000
            || canonical(client, dir).await? != dir
            || (!windows && directory.permissions.unwrap_or_default() & 0o777 != 0o700)
        {
            return Err(failure());
        }
        let mut attrs = FileAttributes::empty();
        if !windows {
            attrs.permissions = Some(0o600);
        }
        let handle = client
            .open(
                &path,
                OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE,
                attrs,
            )
            .await
            .map_err(|_| failure())?
            .handle;
        created_file = true;
        let written = async {
            for (index, chunk) in bytes.chunks(CHUNK).enumerate() {
                client
                    .write(&handle, (index * CHUNK) as u64, chunk.to_vec())
                    .await
                    .map_err(|_| failure())?;
            }
            let file = client.fstat(&handle).await.map_err(|_| failure())?.attrs;
            if kind(&file) != 0o100000
                || file.size != Some(bytes.len() as u64)
                || (!windows && file.permissions.unwrap_or_default() & 0o777 != 0o600)
            {
                return Err(failure());
            }
            Ok(())
        }
        .await;
        let closed = client.close(handle).await.map_err(|_| failure());
        written?;
        closed?;
        if canonical(client, &path).await? != path {
            return Err(failure());
        }
        Ok(Staged {
            path: if windows {
                path[1..].replace('/', "\\")
            } else {
                path.clone()
            },
            size: bytes.len(),
        })
    }
    .await;
    if result.is_err() {
        // Best effort, only the file and directory created by this request;
        // never recursively remove anything or remove a preexisting file.
        if created_file && canonical(client, dir).await.ok().as_deref() == Some(dir) {
            let _ = client.remove(&path).await;
        }
        if canonical(client, dir).await.ok().as_deref() == Some(dir) {
            let _ = client.rmdir(dir).await;
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_safe_basename_is_accepted() {
        for good in [
            "document.pdf",
            "résumé (1).png",
            "data.tar.gz",
            "a'b.txt",
            ".env",
        ] {
            assert_eq!(filename(good).unwrap(), good);
        }
        for bad in [
            "",
            ".",
            "..",
            "../test",
            "/tmp/file",
            "a\\b",
            "C:file",
            "file:stream",
            "con.txt",
            "LPT2",
            "file.",
            "file ",
            "bad\nname",
            "a\u{202e}txt",
            "foo?",
        ] {
            assert!(filename(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn header_decodes_filename_once_without_path_traversal() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-lan-c0d3r-filename",
            "r%C3%A9sum%C3%A9%20file.pdf".parse().unwrap(),
        );
        assert_eq!(request_filename(&headers).unwrap(), "résumé file.pdf");
        for bad in ["..%2fother", "%00", "%zz", "%"] {
            headers.insert("x-lan-c0d3r-filename", bad.parse().unwrap());
            assert!(request_filename(&headers).is_err());
        }
    }

    #[test]
    fn windows_temp_is_normalized_to_a_local_sftp_drive() {
        assert_eq!(
            win_sftp_path(r"C:\Users\Alice\AppData\Local\Temp\").unwrap(),
            "/C:/Users/Alice/AppData/Local/Temp"
        );
        assert!(win_sftp_path(r"\\server\share").is_err());
        assert!(win_sftp_path(r"C:\Temp\..\Windows").is_err());
        assert!(win_sftp_path("relative").is_err());
        assert!(valid_base("/private/tmp", false));
        assert!(!valid_base("/tmp/../other", false));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn actual_sftp_creates_private_distinct_binary_files() {
        use std::{os::unix::fs::PermissionsExt, path::Path, process::Stdio};
        use tokio::process::Command;

        if !Path::new("/usr/lib/openssh/sftp-server").exists() {
            eprintln!("OpenSSH SFTP subsystem unavailable: skipped");
            return;
        }
        let mut child = Command::new("/usr/lib/openssh/sftp-server")
            .arg("-d")
            .arg("/tmp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let stream = tokio::io::join(child.stdout.take().unwrap(), child.stdin.take().unwrap());
        let client = RawSftpSession::new(stream);
        client.init().await.unwrap();

        let data: Vec<u8> = (0..100_001_u32).map(|i| (i % 256) as u8).collect();
        let first = stage_unix(&client, "sample.bin", &data).await.unwrap();
        let second = stage_unix(&client, "sample.bin", &[0, 255, 42])
            .await
            .unwrap();
        assert_ne!(first.path, second.path);
        assert_eq!(first.size, data.len());
        assert_eq!(std::fs::read(&first.path).unwrap(), data);
        assert_eq!(std::fs::read(&second.path).unwrap(), [0, 255, 42]);
        for file in [first, second] {
            let path = Path::new(&file.path);
            let dir = path.parent().unwrap();
            assert!(
                dir.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("lan-c0d3r-drop-")
            );
            assert_eq!(
                std::fs::metadata(dir).unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert_eq!(
                std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            // Remove only the two actual fixture files and their empty dirs.
            std::fs::remove_file(path).unwrap();
            std::fs::remove_dir(dir).unwrap();
        }
        drop(client);
        let _ = child.kill().await;
    }
}
