//! tmux sessions on a machine, as its SSH user: create, list, attach, kill.
//!
//! Session names are strict (STACK.md, security invariant 11), and commands
//! name a session as `=NAME`, which tmux matches exactly: plain `NAME` would
//! also match a longer name that starts with it.

use std::time::Duration;

use serde::Serialize;

use crate::remote::{QuoteError, RemoteCommand};
use crate::ssh::{Session, SshError};

const TIMEOUT: Duration = Duration::from_secs(15);

/// What `list-sessions` prints per session. The name goes last, so a name
/// with `|` in it (made outside lan-coders) cannot shift the other fields.
const LIST_FORMAT: &str =
    "#{session_created}|#{session_activity}|#{session_attached}|#{session_windows}|#{session_name}";

/// A letter or digit, then up to 39 letters, digits, `_` or `-`.
pub fn is_valid_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    matches!(bytes.next(), Some(first) if first.is_ascii_alphanumeric())
        && name.len() <= 40
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TmuxSession {
    pub name: String,
    pub created_at: i64,
    pub activity_at: i64,
    /// How many clients are attached right now.
    pub attached: u32,
    pub windows: u32,
}

#[derive(Debug)]
pub enum TmuxError {
    Ssh(SshError),
    /// A session with that name already exists.
    Exists,
    /// No session has that name.
    NotFound,
    /// tmux failed: what it said.
    Failed(String),
}

impl std::fmt::Display for TmuxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TmuxError::Ssh(error) => error.fmt(f),
            TmuxError::Exists => f.write_str("a session with that name already exists"),
            TmuxError::NotFound => f.write_str("no session has that name"),
            TmuxError::Failed(message) => write!(f, "tmux: {message}"),
        }
    }
}

impl From<SshError> for TmuxError {
    fn from(error: SshError) -> Self {
        TmuxError::Ssh(error)
    }
}

impl From<QuoteError> for TmuxError {
    fn from(error: QuoteError) -> Self {
        TmuxError::Failed(error.to_string())
    }
}

fn exact(name: &str) -> String {
    format!("={name}")
}

pub fn list_command(tmux: &str) -> Result<RemoteCommand, QuoteError> {
    RemoteCommand::found_program(tmux)?
        .flag("list-sessions")
        .flag("-F")
        .arg(LIST_FORMAT)
}

/// A detached session running the user's shell, in their home directory.
pub fn new_command(tmux: &str, name: &str) -> Result<RemoteCommand, QuoteError> {
    RemoteCommand::found_program(tmux)?
        .flag("new-session")
        .flag("-d")
        .flag("-s")
        .arg(name)
}

pub fn kill_command(tmux: &str, name: &str) -> Result<RemoteCommand, QuoteError> {
    RemoteCommand::found_program(tmux)?
        .flag("kill-session")
        .flag("-t")
        .arg(&exact(name))
}

pub fn has_command(tmux: &str, name: &str) -> Result<RemoteCommand, QuoteError> {
    RemoteCommand::found_program(tmux)?
        .flag("has-session")
        .flag("-t")
        .arg(&exact(name))
}

/// Attaches in UTF-8 whatever the session's locale says (`-u`): the browser's
/// terminal is UTF-8.
pub fn attach_command(tmux: &str, name: &str) -> Result<RemoteCommand, QuoteError> {
    RemoteCommand::found_program(tmux)?
        .flag("-u")
        .flag("attach-session")
        .flag("-t")
        .arg(&exact(name))
}

/// Reads `list-sessions` output. Sessions whose names lan-coders would not
/// make are left out: it cannot name them safely.
pub fn parse_list(stdout: &str) -> Vec<TmuxSession> {
    let mut sessions: Vec<TmuxSession> = stdout
        .lines()
        .filter_map(|line| {
            let mut fields = line.splitn(5, '|');
            let created_at = fields.next()?.parse().ok()?;
            let activity_at = fields.next()?.parse().ok()?;
            let attached = fields.next()?.parse().ok()?;
            let windows = fields.next()?.parse().ok()?;
            let name = fields.next()?;
            is_valid_name(name).then(|| TmuxSession {
                name: name.to_string(),
                created_at,
                activity_at,
                attached,
                windows,
            })
        })
        .collect();
    sessions.sort_by(|a, b| a.name.cmp(&b.name));
    sessions
}

/// tmux says this when it has no server running, which means no sessions.
fn no_server(stderr: &str) -> bool {
    stderr.contains("no server running") || stderr.contains("error connecting to")
}

pub async fn list(session: &Session, tmux: &str) -> Result<Vec<TmuxSession>, TmuxError> {
    let output = session.exec(&list_command(tmux)?, None, TIMEOUT).await?;
    if output.success() {
        return Ok(parse_list(&output.stdout_text()));
    }
    let stderr = output.stderr_summary();
    if no_server(&stderr) {
        return Ok(Vec::new());
    }
    Err(TmuxError::Failed(stderr))
}

pub async fn create(session: &Session, tmux: &str, name: &str) -> Result<(), TmuxError> {
    let output = session
        .exec(&new_command(tmux, name)?, None, TIMEOUT)
        .await?;
    if output.success() {
        return Ok(());
    }
    let stderr = output.stderr_summary();
    if stderr.contains("duplicate session") {
        return Err(TmuxError::Exists);
    }
    Err(TmuxError::Failed(stderr))
}

pub async fn kill(session: &Session, tmux: &str, name: &str) -> Result<(), TmuxError> {
    let output = session
        .exec(&kill_command(tmux, name)?, None, TIMEOUT)
        .await?;
    if output.success() {
        return Ok(());
    }
    let stderr = output.stderr_summary();
    if stderr.contains("can't find session") || no_server(&stderr) {
        return Err(TmuxError::NotFound);
    }
    Err(TmuxError::Failed(stderr))
}

pub async fn exists(session: &Session, tmux: &str, name: &str) -> Result<bool, TmuxError> {
    Ok(session
        .exec(&has_command(tmux, name)?, None, TIMEOUT)
        .await?
        .success())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn names_are_strict() {
        for good in ["main", "a", "Agent_2", "claude-work", &"x".repeat(40)] {
            assert!(is_valid_name(good), "{good}");
        }
        for bad in [
            "",
            "-x",
            "_x",
            "a b",
            "a.b",
            "a:b",
            "=a",
            "ñ",
            "a;id",
            "$(id)",
            &"x".repeat(41),
        ] {
            assert!(!is_valid_name(bad), "{bad}");
        }
    }

    #[test]
    fn commands_name_sessions_exactly() {
        let tmux = "/opt/homebrew/bin/tmux";
        assert_eq!(
            attach_command(tmux, "work").unwrap().as_str(),
            "'/opt/homebrew/bin/tmux' -u attach-session -t '=work'"
        );
        assert_eq!(
            kill_command(tmux, "work").unwrap().as_str(),
            "'/opt/homebrew/bin/tmux' kill-session -t '=work'"
        );
        assert_eq!(
            new_command(tmux, "work").unwrap().as_str(),
            "'/opt/homebrew/bin/tmux' new-session -d -s 'work'"
        );
    }

    #[test]
    fn lists_are_parsed_and_odd_names_left_out() {
        let stdout = "1700000000|1700000100|2|3|work\n\
                      1700000000|1700000000|0|1|with space\n\
                      1700000000|1700000000|0|1|a|b\n\
                      garbage\n\
                      1600000000|1600000000|0|1|alpha\n";
        let sessions = parse_list(stdout);
        assert_eq!(
            sessions.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            ["alpha", "work"]
        );
        assert_eq!(
            sessions[1],
            TmuxSession {
                name: "work".into(),
                created_at: 1700000000,
                activity_at: 1700000100,
                attached: 2,
                windows: 3,
            }
        );
    }

    /// Runs a command as the remote shell would, against a tmux server of
    /// its own (`TMUX_TMPDIR`).
    fn run(command: &RemoteCommand, dir: &std::path::Path) -> (bool, String, String) {
        let output = Command::new("sh")
            .arg("-c")
            .arg(command.as_str())
            .env("TMUX_TMPDIR", dir)
            .output()
            .unwrap();
        (
            output.status.success(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    }

    #[test]
    fn the_commands_work_with_the_real_tmux() {
        let Ok(found) = Command::new("sh").arg("-c").arg("command -v tmux").output() else {
            return;
        };
        let tmux = String::from_utf8_lossy(&found.stdout).trim().to_string();
        if tmux.is_empty() {
            eprintln!("tmux is not installed: skipped");
            return;
        }
        let dir = std::env::temp_dir().join(format!("lan-coders-tmux-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let (ok, _, stderr) = run(&list_command(&tmux).unwrap(), &dir);
        assert!(!ok && no_server(&stderr), "{stderr}");
        assert!(run(&new_command(&tmux, "work").unwrap(), &dir).0);
        assert!(run(&new_command(&tmux, "work-2").unwrap(), &dir).0);
        let (ok, _, stderr) = run(&new_command(&tmux, "work").unwrap(), &dir);
        assert!(!ok && stderr.contains("duplicate session"), "{stderr}");

        let (ok, stdout, _) = run(&list_command(&tmux).unwrap(), &dir);
        assert!(ok);
        let names: Vec<String> = parse_list(&stdout).into_iter().map(|s| s.name).collect();
        assert_eq!(names, ["work", "work-2"]);

        // `=work` is exact: it does not reach `work-2`, nor `wor` reach `work`.
        assert!(!run(&has_command(&tmux, "wor").unwrap(), &dir).0);
        assert!(run(&kill_command(&tmux, "work").unwrap(), &dir).0);
        assert!(run(&has_command(&tmux, "work-2").unwrap(), &dir).0);
        let (ok, _, stderr) = run(&kill_command(&tmux, "work").unwrap(), &dir);
        assert!(!ok && stderr.contains("can't find session"), "{stderr}");
        assert!(run(&kill_command(&tmux, "work-2").unwrap(), &dir).0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
