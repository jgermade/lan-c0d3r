//! Agent profiles: how to start an agent in a tmux session.
//!
//! Profiles are data, not code (the agents' flags change faster than
//! releases), with built-in ones for Claude Code, the Antigravity CLI,
//! Codex CLI, OpenCode and GitHub Copilot CLI.
//! Every field is checked before it is stored, and reaches the machine only
//! as a quoted argument (STACK.md, security invariant 11): the agent's
//! command is an argument list that tmux runs without a shell.

use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

use crate::db::{Db, DbError, unix_now as now};
use crate::detect::{Capabilities, InhibitWhat, KeepAwake};
use crate::machines::FieldError;

/// A stored profile.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Profile {
    pub id: i64,
    /// `claude`, `agy`, `codex`, `opencode` or `copilot` for a built-in profile,
    /// which can be reset but not deleted.
    pub builtin: Option<String>,
    pub name: String,
    /// An absolute path, or a command name the login shell finds. `claude`,
    /// `agy`, `codex`, `opencode` and `copilot` run the path detection found.
    pub program: String,
    /// `{session}` and `{machine}` stand for the session's and the machine's
    /// names.
    pub args: Vec<String>,
    /// `~`, `~/…` or an absolute path on the machine.
    pub folder: String,
    pub env: BTreeMap<String, String>,
    pub keep_awake: bool,
    pub login_hint: String,
    pub remote_hint: String,
    pub created_at: i64,
    pub updated_at: i64,
}

/// A profile as the API receives it, before validation.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileInput {
    pub name: Option<String>,
    pub program: Option<String>,
    pub args: Option<Vec<String>>,
    pub folder: Option<String>,
    pub env: Option<BTreeMap<String, String>>,
    pub keep_awake: Option<bool>,
    pub login_hint: Option<String>,
    pub remote_hint: Option<String>,
}

/// A validated profile, ready to store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileFields {
    pub name: String,
    pub program: String,
    pub args: Vec<String>,
    pub folder: String,
    pub env: BTreeMap<String, String>,
    pub keep_awake: bool,
    pub login_hint: String,
    pub remote_hint: String,
}

const MAX_ARGS: usize = 32;
const MAX_ARG: usize = 500;
const MAX_ENV: usize = 32;
const MAX_VALUE: usize = 1000;
const MAX_HINT: usize = 1000;
const PLACEHOLDERS: [&str; 2] = ["{session}", "{machine}"];
/// Tools detection finds by name: a profile naming one runs its path.
const DETECTED: [&str; 5] = ["claude", "agy", "codex", "opencode", "copilot"];
/// Login shells that read `-l -c SCRIPT PROGRAM ARGS…` the POSIX way; any
/// other shell is replaced by `/bin/sh`.
const POSIX_SHELLS: [&str; 6] = ["sh", "bash", "zsh", "ksh", "dash", "mksh"];

/// What the login shell runs: expands a leading `~/` in `CLAUDE_CONFIG_DIR` (so
/// one profile can select a separate Claude Code account across macOS and Linux),
/// runs the program with its arguments, then pauses briefly before exiting with
/// the program's status. Without the pause, tmux can close the pane of a program
/// that exits at once before it has read the program's last output (seen with
/// tmux 3.4 under load), and that output is the error message the user needs.
/// (`code`, since zsh reserves `status`.)
const EXPAND_CONFIG: &str = r#"case "${CLAUDE_CONFIG_DIR:-}" in "~/"*) CLAUDE_CONFIG_DIR="$HOME/${CLAUDE_CONFIG_DIR#"~/"}"; export CLAUDE_CONFIG_DIR ;; esac;"#;
// Claude's fullscreen renderer consumes wheel events and bypasses tmux history.
// Keep the choice local to this launch and honor explicit renderer overrides.
const CLAUDE_SCROLL: &str = r#"if [ -z "${CLAUDE_CODE_NO_FLICKER+x}" ] && [ -z "${CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN+x}" ]; then export CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN=1; fi;"#;
const RUN_AGENT: &str = r#""$0" "$@"; code=$?; sleep 1; exit "$code""#;

// Keep Claude's input off disk and out of argv. Only the two numeric quota
// windows may leave the pipe. Rust parses and validates the resulting JSON.
const STATUS_LINE: &str = r#"
test -n "$TMUX_PANE" || exit 0;
export LC_ALL=C;
limits=$({ tr -d '[:space:]'; echo; } |
sed -nE 's/^.*"rate_limits":(\{([^{}]|\{[^{}]*\})*\}).*$/\1/p' |
grep -E '^("five_hour"|"seven_day"|"used_percentage"|"resets_at"|null|[0-9eE+.,:{}-])+$' |
cut -c 1-1024);
if [ -n "$limits" ]; then
  tmux set-option -pq -t "$TMUX_PANE" @lc_claude_quota "{\"at\":$(date +%s),\"rate_limits\":$limits}";
else
  tmux set-option -pqu -t "$TMUX_PANE" @lc_claude_quota;
fi
"#;

// Respect user, project and managed settings. Never execute commands read
// from a settings file. A user-supplied --settings takes priority as well.
const CLAUDE_SETUP: &str = r#"
lc_settings=$1; shift;
lc_available() {
  for file in "$@"; do
    if [ -e "$file" ]; then
      [ -f "$file" ] && [ -r "$file" ] || return 1;
      if grep -q '"statusLine"' "$file"; then return 1; fi;
    fi;
  done;
  return 0;
};
lc_can_capture() {
  [ -n "${TMUX_PANE:-}" ] && command -v tmux >/dev/null || return 1;
  tmux set-option -pqu -t "$TMUX_PANE" @lc_claude_quota 2>/dev/null || return 1;
  lc_available "${CLAUDE_CONFIG_DIR:-$HOME/.claude}/settings.json"
    /etc/claude-code/managed-settings.json "/Library/Application Support/ClaudeCode/managed-settings.json" || return 1;
  lc_dir=$PWD;
  while [ -n "$lc_dir" ]; do
    lc_available "$lc_dir/.claude/settings.json" "$lc_dir/.claude/settings.local.json" || return 1;
    lc_dir=${lc_dir%/*};
  done;
};
if lc_can_capture; then set -- --settings "$lc_settings" "$@"; fi;
"#;

fn one_line(script: &str) -> String {
    script.lines().map(str::trim).collect::<Vec<_>>().join(" ")
}

fn status_settings() -> String {
    serde_json::json!({"statusLine":{"type":"command","command":one_line(STATUS_LINE)}}).to_string()
}

fn field_error(field: &'static str, message: impl Into<String>) -> FieldError {
    FieldError {
        field,
        message: message.into(),
    }
}

fn has_control(value: &str) -> bool {
    value.chars().any(char::is_control)
}

/// Default starting folder on a remote machine when a profile or session omits it.
pub const DEFAULT_FOLDER: &str = "~/c0d3r";

/// A folder on the machine: `~`, `~/…` or an absolute path.
pub fn check_folder(folder: &str) -> Result<String, FieldError> {
    let folder = folder.trim();
    let rule = "a folder is ~, ~/… or an absolute path";
    if folder.is_empty() || folder.len() > MAX_ARG || has_control(folder) {
        return Err(field_error("folder", rule));
    }
    if !(folder == "~" || folder.starts_with("~/") || folder.starts_with('/')) {
        return Err(field_error("folder", rule));
    }
    if folder.ends_with(';') {
        return Err(field_error("folder", "a folder cannot end with `;`"));
    }
    Ok(folder.to_string())
}

fn is_env_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    matches!(bytes.next(), Some(first) if first.is_ascii_alphabetic() || first == b'_')
        && name.len() <= 64
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn check_hint(field: &'static str, hint: Option<String>) -> Result<String, FieldError> {
    let hint = hint.unwrap_or_default().trim().to_string();
    if hint.chars().count() > MAX_HINT {
        return Err(field_error(field, format!("at most {MAX_HINT} characters")));
    }
    if hint.chars().any(|c| c.is_control() && c != '\n') {
        return Err(field_error(
            field,
            "no control characters other than line breaks",
        ));
    }
    Ok(hint)
}

impl ProfileInput {
    pub fn validate(self) -> Result<ProfileFields, FieldError> {
        let name = self.name.unwrap_or_default().trim().to_string();
        if name.is_empty() || name.chars().count() > 40 || has_control(&name) {
            return Err(field_error("name", "a name is 1 to 40 characters"));
        }

        let program = self.program.unwrap_or_default().trim().to_string();
        let plain = !program.is_empty()
            && program
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'+' | b'-'))
            && !program.starts_with('-');
        let path = program.starts_with('/') && program.len() <= MAX_ARG && !has_control(&program);
        if !(plain || path) {
            return Err(field_error(
                "program",
                "a program is an absolute path, or a command name of letters, digits, `.`, \
                 `_`, `+` and `-`",
            ));
        }

        let args = self.args.unwrap_or_default();
        if args.len() > MAX_ARGS {
            return Err(field_error("args", format!("at most {MAX_ARGS} arguments")));
        }
        for arg in &args {
            if arg.chars().count() > MAX_ARG || has_control(arg) {
                return Err(field_error(
                    "args",
                    format!("an argument is at most {MAX_ARG} characters, on one line"),
                ));
            }
            if let Some(unknown) = unknown_placeholder(arg) {
                return Err(field_error(
                    "args",
                    format!("{unknown} is not a placeholder: use {{session}} or {{machine}}"),
                ));
            }
        }

        let folder = check_folder(self.folder.as_deref().unwrap_or(DEFAULT_FOLDER))?;

        let env = self.env.unwrap_or_default();
        if env.len() > MAX_ENV {
            return Err(field_error("env", format!("at most {MAX_ENV} variables")));
        }
        for (key, value) in &env {
            if !is_env_name(key) {
                return Err(field_error(
                    "env",
                    format!("{key:?} is not a variable name (letters, digits and `_`)"),
                ));
            }
            if value.chars().count() > MAX_VALUE || has_control(value) {
                return Err(field_error(
                    "env",
                    format!("the value of {key} is at most {MAX_VALUE} characters, on one line"),
                ));
            }
        }

        Ok(ProfileFields {
            name,
            program,
            args,
            folder,
            env,
            keep_awake: self.keep_awake.unwrap_or(true),
            login_hint: check_hint("login_hint", self.login_hint)?,
            remote_hint: check_hint("remote_hint", self.remote_hint)?,
        })
    }
}

/// A `{word}` in `arg` that is not a placeholder.
fn unknown_placeholder(arg: &str) -> Option<String> {
    let mut rest = arg;
    while let Some(start) = rest.find('{') {
        let after = &rest[start..];
        let end = after.find('}')?;
        let word = &after[..=end];
        let looks_like_one = word.len() > 2
            && word[1..word.len() - 1]
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b == b'_');
        if looks_like_one && !PLACEHOLDERS.contains(&word) {
            return Some(word.to_string());
        }
        rest = &after[end + 1..];
    }
    None
}

/// The built-in profiles, by key.
pub const BUILTINS: [&str; 5] = ["claude", "agy", "codex", "opencode", "copilot"];

pub fn builtin(key: &str) -> Option<ProfileFields> {
    let fields = match key {
        "claude" => ProfileFields {
            name: "Claude Code".into(),
            program: "claude".into(),
            args: vec!["--remote-control".into(), "{session} on {machine}".into()],
            folder: DEFAULT_FOLDER.into(),
            env: BTreeMap::new(),
            keep_awake: true,
            login_hint: "The first time, Claude Code asks you to sign in: open the link it \
                         shows (it is in Links), sign in with your Claude subscription, and \
                         paste the code back into the terminal. It may also ask you to trust \
                         the folder and to enable Remote Control: answer in the terminal. \
                         Remote Control needs a Pro, Max, Team or Enterprise plan, not an API \
                         key."
                .into(),
            remote_hint: "In the Claude app or at claude.ai/code, open the session named \
                          \u{201c}{session} on {machine}\u{201d}. Its link is also in Links."
                .into(),
        },
        "agy" => ProfileFields {
            name: "Antigravity CLI".into(),
            program: "agy".into(),
            args: vec!["--remote-control".into()],
            folder: DEFAULT_FOLDER.into(),
            env: BTreeMap::new(),
            keep_awake: true,
            login_hint: "The first time, agy asks you to sign in with your Google account: open \
                         the link it shows (it is in Links). A Workspace account needs Remote \
                         Control enabled by its admin."
                .into(),
            remote_hint: "agy prints a link to this conversation when Remote Control is on: \
                          open it from Links, or find the machine in the Antigravity app."
                .into(),
        },
        "codex" => ProfileFields {
            name: "Codex CLI".into(),
            program: "codex".into(),
            args: vec![],
            folder: DEFAULT_FOLDER.into(),
            env: BTreeMap::new(),
            keep_awake: true,
            login_hint: "The first time, Codex CLI asks you to sign in. Complete the browser \
                         flow it opens (its link is in Links), or run `codex login` in the \
                         terminal. lan-c0d3r never receives or stores its credentials."
                .into(),
            remote_hint: "Codex CLI stays in this tmux session: reconnect from this browser \
                          terminal to continue the same conversation."
                .into(),
        },
        "opencode" => ProfileFields {
            name: "OpenCode".into(),
            program: "opencode".into(),
            args: vec![],
            folder: DEFAULT_FOLDER.into(),
            env: BTreeMap::new(),
            keep_awake: true,
            login_hint: "In OpenCode, use /connect to configure a model provider. \
                         Complete the provider login on the target machine. lan-c0d3r \
                         does not manage OpenCode accounts."
                .into(),
            remote_hint: "OpenCode stays in this tmux session: reconnect from this browser \
                          terminal to continue the same conversation."
                .into(),
        },
        "copilot" => ProfileFields {
            name: "GitHub Copilot CLI".into(),
            program: "copilot".into(),
            args: vec![],
            folder: DEFAULT_FOLDER.into(),
            env: BTreeMap::new(),
            keep_awake: true,
            login_hint: "The first time, type /login in Copilot: open the link it shows (it is \
                         in Links) and enter the one-time code there. It needs a GitHub \
                         account with access to Copilot. It may also ask you to trust the \
                         folder. lan-c0d3r never receives or stores its credentials."
                .into(),
            remote_hint: "Copilot stays in this tmux session: reconnect from this browser \
                          terminal to continue the same conversation. To also share it with \
                          GitHub, type /remote on in Copilot."
                .into(),
        },
        _ => return None,
    };
    Some(fields)
}

#[derive(Debug)]
pub enum ProfileError {
    Db(DbError),
    /// Another profile already has this name.
    NameTaken,
}

impl From<DbError> for ProfileError {
    fn from(error: DbError) -> Self {
        ProfileError::Db(error)
    }
}

impl From<rusqlite::Error> for ProfileError {
    fn from(error: rusqlite::Error) -> Self {
        match &error {
            rusqlite::Error::SqliteFailure(failure, _)
                if failure.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE =>
            {
                ProfileError::NameTaken
            }
            _ => ProfileError::Db(DbError::Sqlite(error)),
        }
    }
}

impl std::fmt::Display for ProfileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProfileError::Db(error) => error.fmt(f),
            ProfileError::NameTaken => f.write_str("another profile already has this name"),
        }
    }
}

const COLUMNS: &str = "id, builtin, name, program, args, folder, env, keep_awake, login_hint, \
                       remote_hint, created_at, updated_at";

fn from_row(row: &Row<'_>) -> rusqlite::Result<Profile> {
    // Stored as JSON by this module; anything else reads as empty.
    let args: String = row.get("args")?;
    let env: String = row.get("env")?;
    Ok(Profile {
        id: row.get("id")?,
        builtin: row.get("builtin")?,
        name: row.get("name")?,
        program: row.get("program")?,
        args: serde_json::from_str(&args).unwrap_or_default(),
        folder: row.get("folder")?,
        env: serde_json::from_str(&env).unwrap_or_default(),
        keep_awake: row.get("keep_awake")?,
        login_hint: row.get("login_hint")?,
        remote_hint: row.get("remote_hint")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

fn json(value: &impl Serialize) -> String {
    serde_json::to_string(value).expect("strings serialize")
}

/// Adds the built-in profiles a database does not have yet: on a new one,
/// and when a release brings a new built-in. A name already taken by the
/// user's own profile gets a suffix.
pub fn add_missing_builtins(connection: &Connection) -> Result<(), DbError> {
    for key in BUILTINS {
        let present: Option<i64> = connection
            .query_row(
                "SELECT id FROM agent_profiles WHERE builtin = ?1",
                [key],
                |row| row.get(0),
            )
            .optional()?;
        if present.is_some() {
            continue;
        }
        let fields = builtin(key).expect("a known built-in");
        let mut name = fields.name.clone();
        for n in 2.. {
            let taken: Option<i64> = connection
                .query_row(
                    "SELECT id FROM agent_profiles WHERE name = ?1",
                    [&name],
                    |row| row.get(0),
                )
                .optional()?;
            if taken.is_none() {
                break;
            }
            name = format!("{} ({n})", fields.name);
        }
        connection.execute(
            "INSERT INTO agent_profiles (builtin, name, program, args, folder, env, keep_awake, \
             login_hint, remote_hint, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)",
            params![
                key,
                name,
                fields.program,
                json(&fields.args),
                fields.folder,
                json(&fields.env),
                fields.keep_awake,
                fields.login_hint,
                fields.remote_hint,
                now(),
            ],
        )?;
    }
    Ok(())
}

impl Db {
    pub async fn list_profiles(&self) -> Result<Vec<Profile>, ProfileError> {
        self.call(|connection| {
            let mut statement = connection.prepare(&format!(
                "SELECT {COLUMNS} FROM agent_profiles ORDER BY builtin IS NULL, name"
            ))?;
            let profiles = statement
                .query_map([], from_row)?
                .collect::<Result<_, _>>()?;
            Ok(profiles)
        })
        .await
    }

    pub async fn get_profile(&self, id: i64) -> Result<Option<Profile>, ProfileError> {
        self.call(move |connection| {
            Ok(connection
                .query_row(
                    &format!("SELECT {COLUMNS} FROM agent_profiles WHERE id = ?1"),
                    [id],
                    from_row,
                )
                .optional()?)
        })
        .await
    }

    pub async fn create_profile(&self, fields: ProfileFields) -> Result<Profile, ProfileError> {
        self.call(move |connection| {
            Ok(connection.query_row(
                &format!(
                    "INSERT INTO agent_profiles (name, program, args, folder, env, keep_awake, \
                     login_hint, remote_hint, created_at, updated_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9) RETURNING {COLUMNS}"
                ),
                params![
                    fields.name,
                    fields.program,
                    json(&fields.args),
                    fields.folder,
                    json(&fields.env),
                    fields.keep_awake,
                    fields.login_hint,
                    fields.remote_hint,
                    now(),
                ],
                from_row,
            )?)
        })
        .await
    }

    /// Replaces a profile's fields. `None` when there is no such profile.
    pub async fn update_profile(
        &self,
        id: i64,
        fields: ProfileFields,
    ) -> Result<Option<Profile>, ProfileError> {
        self.call(move |connection| {
            Ok(connection
                .query_row(
                    &format!(
                        "UPDATE agent_profiles SET name = ?2, program = ?3, args = ?4, \
                         folder = ?5, env = ?6, keep_awake = ?7, login_hint = ?8, \
                         remote_hint = ?9, updated_at = ?10 WHERE id = ?1 RETURNING {COLUMNS}"
                    ),
                    params![
                        id,
                        fields.name,
                        fields.program,
                        json(&fields.args),
                        fields.folder,
                        json(&fields.env),
                        fields.keep_awake,
                        fields.login_hint,
                        fields.remote_hint,
                        now(),
                    ],
                    from_row,
                )
                .optional()?)
        })
        .await
    }

    /// Deletes a profile that is not built in. `None`: no such profile;
    /// `Some(false)`: it is built in, and stays.
    pub async fn delete_profile(&self, id: i64) -> Result<Option<bool>, ProfileError> {
        self.call(move |connection| {
            let builtin: Option<Option<String>> = connection
                .query_row(
                    "SELECT builtin FROM agent_profiles WHERE id = ?1",
                    [id],
                    |row| row.get(0),
                )
                .optional()?;
            match builtin {
                None => Ok(None),
                Some(Some(_)) => Ok(Some(false)),
                Some(None) => {
                    connection.execute("DELETE FROM agent_profiles WHERE id = ?1", [id])?;
                    Ok(Some(true))
                }
            }
        })
        .await
    }
}

/// How a session is kept awake, as tmux's `@lc_awake` records it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Awake {
    /// No sleep while the agent runs.
    Full,
    /// Only idle sleep is held off (Linux, when polkit allows no more).
    Idle,
    /// Not kept awake: the profile says so, or the machine has no way to.
    No,
}

impl Awake {
    pub fn as_str(self) -> &'static str {
        match self {
            Awake::Full => "full",
            Awake::Idle => "idle",
            Awake::No => "no",
        }
    }
}

/// Why an agent cannot start on a machine.
#[derive(Debug, PartialEq, Eq)]
pub enum LaunchError {
    /// The profile runs `claude`, `agy`, `codex`, `opencode` or `copilot`, and detection
    /// did not find it.
    NotFound(String),
}

impl std::fmt::Display for LaunchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LaunchError::NotFound(program) => write!(
                f,
                "{program} was not found on this machine: install it, then detect the machine \
                 again"
            ),
        }
    }
}

/// What tmux runs for an agent session.
#[derive(Debug, PartialEq, Eq)]
pub struct Launch {
    /// `NAME=VALUE` for tmux's `-e`.
    pub env: Vec<String>,
    /// The command, as arguments: no shell reads them.
    pub argv: Vec<String>,
    pub awake: Awake,
    /// `Some(true|false)` for profiles that support `--remote-control`
    /// (`claude` and `agy`), `None` for all others.
    pub remote_control: Option<bool>,
}

fn remote_control_kind(profile: &Profile) -> Option<&'static str> {
    if profile.builtin.as_deref() == Some("claude") {
        return Some("claude");
    }
    if profile.builtin.as_deref() == Some("agy") {
        return Some("agy");
    }
    match profile.program.rsplit('/').next().unwrap_or("") {
        "claude" => Some("claude"),
        "agy" => Some("agy"),
        _ => None,
    }
}

/// Whether `profile` runs an agent whose CLI accepts `--remote-control`.
pub fn supports_remote_control(profile: &Profile) -> bool {
    remote_control_kind(profile).is_some()
}

/// Whether `args` already turn Remote Control on.
pub fn has_remote_control(args: &[String]) -> bool {
    args.iter()
        .any(|arg| arg == "--remote-control" || arg.starts_with("--remote-control="))
}

/// Returns a copy of `profile` with `--remote-control` added or removed.
pub fn with_remote_control(profile: &Profile, enabled: bool) -> Profile {
    let kind = remote_control_kind(profile);
    let mut updated = profile.clone();
    let mut stripped = Vec::with_capacity(profile.args.len());
    let mut preserved_value: Option<String> = None;
    let mut iter = profile.args.iter().peekable();
    while let Some(arg) = iter.next() {
        if arg == "--remote-control" {
            if kind == Some("claude")
                && let Some(next) = iter.peek()
                && !next.starts_with('-')
            {
                preserved_value = Some((*iter.next().unwrap()).clone());
            }
            continue;
        }
        if let Some(value) = arg.strip_prefix("--remote-control=") {
            if !value.is_empty() {
                preserved_value = Some(value.to_string());
            }
            continue;
        }
        stripped.push(arg.clone());
    }
    if enabled {
        let mut prefix = vec!["--remote-control".to_string()];
        if kind == Some("claude") {
            prefix.push(preserved_value.unwrap_or_else(|| "{session} on {machine}".into()));
        }
        prefix.extend(stripped);
        updated.args = prefix;
    } else {
        updated.args = stripped;
    }
    updated
}

/// Generates a random RFC 4122 version-4 UUID string.
pub fn new_uuid() -> String {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).expect("the operating system's randomness");
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0],
        b[1],
        b[2],
        b[3],
        b[4],
        b[5],
        b[6],
        b[7],
        b[8],
        b[9],
        b[10],
        b[11],
        b[12],
        b[13],
        b[14],
        b[15]
    )
}

/// Whether `id` is a canonical 36-character hex UUID.
pub fn is_valid_session_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(i, &c)| match i {
            8 | 13 | 18 | 23 => c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}

fn has_resume_arg(args: &[String]) -> bool {
    args.iter().any(|arg| {
        matches!(
            arg.as_str(),
            "-c" | "--continue"
                | "-r"
                | "--resume"
                | "--conversation"
                | "--session-id"
                | "--new-project"
        ) || arg.starts_with("--resume=")
            || arg.starts_with("--conversation=")
            || arg.starts_with("--session-id=")
    })
}

/// Prepends `--session-id <id>` for new `claude` sessions that do not already
/// specify a session or resume flag. Returns whether the ID was attached.
pub fn with_initial_session_id(profile: &Profile, session_id: &str) -> (Profile, bool) {
    if remote_control_kind(profile) != Some("claude")
        || has_resume_arg(&profile.args)
        || !is_valid_session_id(session_id)
    {
        return (profile.clone(), false);
    }
    let mut updated = profile.clone();
    let mut args = vec!["--session-id".to_string(), session_id.to_string()];
    args.extend(profile.args.iter().cloned());
    updated.args = args;
    (updated, true)
}

/// Appends resume arguments for relaunching an agent session (`--resume <id>`
/// for `claude` when a valid `@lc_session_id` is stored, else `--continue` for
/// both `claude` and `agy`), unless the profile already specifies one.
pub fn with_resume(profile: &Profile, session_id: Option<&str>) -> Profile {
    if has_resume_arg(&profile.args) {
        return profile.clone();
    }
    let mut updated = profile.clone();
    match remote_control_kind(profile) {
        Some("claude") => {
            if let Some(id) = session_id.filter(|id| is_valid_session_id(id)) {
                updated.args.push("--resume".into());
                updated.args.push(id.into());
            } else {
                updated.args.push("--continue".into());
            }
        }
        Some("agy") => {
            updated.args.push("--continue".into());
        }
        _ => {}
    }
    updated
}

/// A copy of `profile` that starts from an earlier conversation: the agent's own
/// list of them, or the folder's last one where its CLI has no option for the
/// list. `None` where that is not known, or its arguments already choose one.
/// The UI has the same rules (`resumeKind` in `ui/src/profiles.ts`).
pub fn with_conversation_choice(profile: &Profile) -> Option<Profile> {
    let args = &profile.args;
    let has = |names: &[&str]| {
        args.iter()
            .any(|arg| names.contains(&arg.split('=').next().unwrap_or(arg)))
    };
    let program = profile.program.rsplit('/').next().unwrap_or("");
    let mut updated = profile.clone();
    match profile.builtin.as_deref().unwrap_or(program) {
        // A subcommand: before the options, and not after another one.
        "codex" if args.first().is_none_or(|arg| arg.starts_with('-')) => {
            updated.args.insert(0, "resume".into());
        }
        "claude" | "copilot" if !has_resume_arg(args) && !has(&["--connect"]) => {
            updated.args.push("--resume".into());
        }
        "agy" | "opencode" if !has_resume_arg(args) && !has(&["-s", "--session"]) => {
            updated.args.push("--continue".into());
        }
        _ => return None,
    }
    Some(updated)
}

/// The command for `profile` in session `session` of machine `machine`:
///
/// `[keep-awake wrapper] LOGIN_SHELL -l -c SCRIPT PROGRAM [SETTINGS] ARGS…`
///
/// The login shell sets up the user's environment (Homebrew's `PATH`,
/// for instance), runs the program and exits with its status, which is
/// then the session's.
pub fn launch(
    profile: &Profile,
    machine: &str,
    session: &str,
    capabilities: &Capabilities,
) -> Result<Launch, LaunchError> {
    let program = if profile.program.starts_with('/') {
        profile.program.clone()
    } else if DETECTED.contains(&profile.program.as_str()) {
        let tool = match profile.program.as_str() {
            "claude" => capabilities.tools.claude.as_ref(),
            "agy" => capabilities.tools.agy.as_ref(),
            "codex" => capabilities.tools.codex.as_ref(),
            "opencode" => capabilities.tools.opencode.as_ref(),
            "copilot" => capabilities.tools.copilot.as_ref(),
            _ => unreachable!("only detected programs reach this branch"),
        };
        tool.map(|tool| tool.path.clone())
            .ok_or_else(|| LaunchError::NotFound(profile.program.clone()))?
    } else {
        profile.program.clone()
    };

    let shell = capabilities
        .shell
        .as_deref()
        .filter(|shell| {
            shell.starts_with('/')
                && shell
                    .rsplit('/')
                    .next()
                    .is_some_and(|name| POSIX_SHELLS.contains(&name))
        })
        .unwrap_or("/bin/sh");

    let (mut argv, awake) = match (&capabilities.keep_awake, profile.keep_awake) {
        (Some(KeepAwake::Caffeinate { caffeinate }), true) => {
            (vec![caffeinate.clone(), "-s".into()], Awake::Full)
        }
        (Some(KeepAwake::SystemdInhibit { inhibit, what }), true) => (
            vec![
                inhibit.clone(),
                what.as_arg().into(),
                "--who=lan-c0d3r".into(),
                format!("--why=Agent session {session}"),
                "--mode=block".into(),
            ],
            match what {
                InhibitWhat::SleepAndIdle => Awake::Full,
                InhibitWhat::Idle => Awake::Idle,
            },
        ),
        _ => (Vec::new(), Awake::No),
    };
    let claude = profile.program.rsplit('/').next() == Some("claude");
    let scroll = if claude { CLAUDE_SCROLL } else { "" };
    let capture = claude
        && !profile
            .args
            .iter()
            .any(|arg| arg == "--settings" || arg.starts_with("--settings="));
    let setup = if capture {
        one_line(CLAUDE_SETUP)
    } else {
        String::new()
    };
    argv.extend([
        shell.to_string(),
        "-l".into(),
        "-c".into(),
        format!("{EXPAND_CONFIG} {scroll} {setup} {RUN_AGENT}"),
        program,
    ]);
    if capture {
        argv.push(status_settings());
    }
    argv.extend(profile.args.iter().map(|arg| {
        arg.replace("{session}", session)
            .replace("{machine}", machine)
    }));

    // Keep default Codex conversations in tmux history, including resume.
    // Leave custom arguments and subcommands under the user's control.
    if profile.builtin.as_deref() == Some("codex")
        && profile.program == "codex"
        && (profile.args.is_empty() || profile.args == ["resume"])
    {
        argv.push("--no-alt-screen".into());
    }

    let mut env = Vec::new();
    if let Some(locale) = &capabilities.locale
        && !profile.env.contains_key("LANG")
    {
        env.push(format!("LANG={locale}"));
    }
    env.extend(
        profile
            .env
            .iter()
            .map(|(key, value)| format!("{key}={value}")),
    );

    let remote_control =
        supports_remote_control(profile).then(|| has_remote_control(&profile.args));

    Ok(Launch {
        env,
        argv,
        awake,
        remote_control,
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UsageBucket {
    pub id: String,
    pub name: String,
    pub window: String,
    /// Remaining quota percentage, 0..=100.
    pub remaining_percent: u8,
    pub reset_time: Option<String>,
    pub description: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UsageGroup {
    pub name: String,
    pub description: Option<String>,
    pub buckets: Vec<UsageBucket>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AgentUsage {
    pub agent: &'static str,
    pub description: Option<String>,
    pub groups: Vec<UsageGroup>,
}

/// Only accept recent per-pane samples. Never forward the status line input.
pub fn claude_usage(sample: &str, now: i64) -> Option<AgentUsage> {
    let data: serde_json::Value = serde_json::from_str(sample).ok()?;
    if !(now - 900..=now + 60).contains(&data["at"].as_i64()?) {
        return None;
    }
    let buckets: Vec<_> = [("five_hour", "5h"), ("seven_day", "weekly")]
        .into_iter()
        .filter_map(|(id, window)| {
            let limit = &data["rate_limits"][id];
            let used = limit["used_percentage"].as_f64()?;
            if !(0.0..=100.0).contains(&used)
                || limit["resets_at"]
                    .as_i64()
                    .is_some_and(|reset| reset <= now)
            {
                return None;
            }
            Some(UsageBucket {
                id: id.into(),
                name: window.into(),
                window: window.into(),
                remaining_percent: (100.0 - used).round() as u8,
                reset_time: None,
                description: None,
            })
        })
        .collect();
    (!buckets.is_empty()).then(|| AgentUsage {
        agent: "claude",
        description: None,
        groups: vec![UsageGroup {
            name: "Claude".into(),
            description: None,
            buckets,
        }],
    })
}

/// Only publish recognized account windows, never raw app-server payloads.
pub fn codex_usage(limits: &serde_json::Value) -> AgentUsage {
    let buckets: Vec<_> = ["primary", "secondary"]
        .into_iter()
        .filter_map(|id| {
            let value = &limits[id];
            let window = match value["windowDurationMins"].as_u64()? {
                300 => "5h",
                10080 => "weekly",
                _ => return None,
            };
            let used = value["usedPercent"].as_f64()?;
            if !(0.0..=100.0).contains(&used) {
                return None;
            }
            Some(UsageBucket {
                id: id.into(),
                name: window.into(),
                window: window.into(),
                remaining_percent: (100.0 - used).round() as u8,
                reset_time: None,
                description: None,
            })
        })
        .collect();
    let mut groups = Vec::new();
    if !buckets.is_empty() {
        groups.push(UsageGroup {
            name: "Codex".into(),
            description: None,
            buckets,
        });
    }
    AgentUsage {
        agent: "codex",
        description: None,
        groups,
    }
}

/// Parses the stdout of `agy usage --json`.
pub fn parse_agy_usage(stdout: &str) -> Result<AgentUsage, String> {
    let line = stdout
        .lines()
        .rev()
        .find(|line| line.trim_start().starts_with('{'))
        .ok_or_else(|| "agy usage returned no JSON output".to_string())?;
    let root: serde_json::Value =
        serde_json::from_str(line).map_err(|error| format!("invalid agy usage JSON: {error}"))?;
    let data = root
        .get("command")
        .and_then(|command| command.get("data"))
        .ok_or_else(|| "agy usage JSON is missing command.data".to_string())?;
    let description = data
        .get("description")
        .and_then(|value| value.as_str())
        .filter(|text| !text.is_empty())
        .map(str::to_string);
    let mut groups = Vec::new();
    if let Some(raw_groups) = data.get("groups").and_then(|value| value.as_array()) {
        for group in raw_groups {
            let Some(name) = group.get("name").and_then(|value| value.as_str()) else {
                continue;
            };
            let group_desc = group
                .get("description")
                .and_then(|value| value.as_str())
                .filter(|text| !text.is_empty())
                .map(str::to_string);
            let mut buckets = Vec::new();
            if let Some(raw_buckets) = group.get("buckets").and_then(|value| value.as_array()) {
                for bucket in raw_buckets {
                    let Some(id) = bucket.get("id").and_then(|value| value.as_str()) else {
                        continue;
                    };
                    let b_name = bucket
                        .get("name")
                        .and_then(|value| value.as_str())
                        .unwrap_or(id);
                    let window = bucket
                        .get("window")
                        .and_then(|value| value.as_str())
                        .unwrap_or("");
                    let Some(fraction) = bucket
                        .get("remaining_fraction")
                        .and_then(|value| value.as_f64())
                    else {
                        continue;
                    };
                    let remaining_percent = (fraction.clamp(0.0, 1.0) * 100.0).round() as u8;
                    let reset_time = bucket
                        .get("reset_time")
                        .and_then(|value| value.as_str())
                        .filter(|text| !text.is_empty())
                        .map(str::to_string);
                    let b_desc = bucket
                        .get("description")
                        .and_then(|value| value.as_str())
                        .filter(|text| !text.is_empty())
                        .map(str::to_string);
                    buckets.push(UsageBucket {
                        id: id.to_string(),
                        name: b_name.to_string(),
                        window: window.to_string(),
                        remaining_percent,
                        reset_time,
                        description: b_desc,
                    });
                }
            }
            if !buckets.is_empty() {
                groups.push(UsageGroup {
                    name: name.to_string(),
                    description: group_desc,
                    buckets,
                });
            }
        }
    }
    Ok(AgentUsage {
        agent: "agy",
        description,
        groups,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detect::{Tool, Tools};

    fn input() -> ProfileInput {
        ProfileInput {
            name: Some("Codex".into()),
            program: Some("codex".into()),
            args: Some(vec!["--yolo".into()]),
            ..Default::default()
        }
    }

    #[test]
    fn profiles_are_validated() {
        let fields = input().validate().unwrap();
        assert_eq!(fields.folder, DEFAULT_FOLDER);
        assert!(fields.keep_awake);

        let bad = |change: fn(&mut ProfileInput), field: &str| {
            let mut input = input();
            change(&mut input);
            assert_eq!(input.validate().unwrap_err().field, field);
        };
        bad(|i| i.name = Some(" ".into()), "name");
        bad(|i| i.name = Some("x".repeat(41)), "name");
        bad(|i| i.program = Some("rm -rf".into()), "program");
        bad(|i| i.program = Some("-x".into()), "program");
        bad(|i| i.program = Some("bin/claude".into()), "program");
        bad(|i| i.program = Some("$(id)".into()), "program");
        bad(|i| i.args = Some(vec!["a\nb".into()]), "args");
        bad(|i| i.args = Some(vec!["{sesion}".into()]), "args");
        bad(|i| i.args = Some(vec!["x".into(); 33]), "args");
        bad(|i| i.folder = Some("code".into()), "folder");
        bad(|i| i.folder = Some("~user/code".into()), "folder");
        bad(|i| i.folder = Some("/tmp/x;".into()), "folder");
        bad(
            |i| i.env = Some([("1A".to_string(), "x".to_string())].into()),
            "env",
        );
        bad(
            |i| i.env = Some([("A".to_string(), "x\ny".to_string())].into()),
            "env",
        );
        bad(|i| i.login_hint = Some("\u{1b}[31m".into()), "login_hint");

        let mut input = input();
        input.program = Some("/opt/tools/my agent".into());
        input.args = Some(vec![
            "{session}".into(),
            "{not a placeholder}".into(),
            "{".into(),
        ]);
        input.folder = Some("~/code/my repo".into());
        input.login_hint = Some("line one\nline two".into());
        assert!(input.validate().is_ok());
    }

    #[test]
    fn built_ins_are_valid_profiles() {
        for key in BUILTINS {
            let fields = builtin(key).unwrap();
            let input = ProfileInput {
                name: Some(fields.name.clone()),
                program: Some(fields.program.clone()),
                args: Some(fields.args.clone()),
                folder: Some(fields.folder.clone()),
                env: Some(fields.env.clone()),
                keep_awake: Some(fields.keep_awake),
                login_hint: Some(fields.login_hint.clone()),
                remote_hint: Some(fields.remote_hint.clone()),
            };
            assert_eq!(input.validate().unwrap(), fields, "{key}");
        }
        assert_eq!(builtin("claude").unwrap().args[0], "--remote-control");
        assert_eq!(builtin("agy").unwrap().args, ["--remote-control"]);
        assert!(builtin("opencode").unwrap().args.is_empty());
        assert!(builtin("copilot").unwrap().args.is_empty());
    }

    #[test]
    fn default_codex_uses_inline_history() {
        let mut p = profile("codex");
        p.builtin = Some("codex".into());
        p.args = builtin("codex").unwrap().args;
        let argv = |p: &Profile| launch(p, "mini", "main", &mac()).unwrap().argv;
        assert_eq!(argv(&p).last().unwrap(), "--no-alt-screen");
        let resume = with_conversation_choice(&p).unwrap();
        assert!(argv(&resume).ends_with(&["resume".into(), "--no-alt-screen".into()]));
        p.args.push("exec".into());
        assert_eq!(argv(&p).last().unwrap(), "exec");
        p.args.clear();
        p.builtin = None;
        assert!(!argv(&p).contains(&"--no-alt-screen".into()));
    }

    fn profile(program: &str) -> Profile {
        let fields = builtin("claude").unwrap();
        Profile {
            id: 1,
            builtin: Some("claude".into()),
            name: fields.name,
            program: program.into(),
            args: fields.args,
            folder: fields.folder,
            env: fields.env,
            keep_awake: true,
            login_hint: fields.login_hint,
            remote_hint: fields.remote_hint,
            created_at: 0,
            updated_at: 0,
        }
    }

    fn mac() -> Capabilities {
        Capabilities {
            os: "macos".into(),
            shell: Some("/bin/zsh".into()),
            locale: Some("en_US.UTF-8".into()),
            keep_awake: Some(KeepAwake::Caffeinate {
                caffeinate: "/usr/bin/caffeinate".into(),
            }),
            tools: Tools {
                claude: Some(Tool {
                    path: "/Users/coder/.local/bin/claude".into(),
                    version: None,
                }),
                codex: Some(Tool {
                    path: "/Users/coder/.local/bin/codex".into(),
                    version: None,
                }),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn claude_on_a_mac() {
        let launch = launch(&profile("claude"), "mini", "main", &mac()).unwrap();
        assert_eq!(launch.env, ["LANG=en_US.UTF-8"]);
        assert_eq!(
            launch.argv,
            [
                "/usr/bin/caffeinate",
                "-s",
                "/bin/zsh",
                "-l",
                "-c",
                &format!(
                    "{EXPAND_CONFIG} {CLAUDE_SCROLL} {} {RUN_AGENT}",
                    one_line(CLAUDE_SETUP)
                ),
                "/Users/coder/.local/bin/claude",
                &status_settings(),
                "--remote-control",
                "main on mini",
            ]
        );
        assert_eq!(launch.awake, Awake::Full);
    }

    #[test]
    fn classic_scrolling_is_specific_to_claude_and_independent_of_status_settings() {
        let mut custom = profile("/opt/bin/claude");
        custom.args = vec!["--settings".into(), "{}".into()];
        let launch_for = |p: &Profile| launch(p, "mini", "main", &mac()).unwrap().argv;
        assert!(launch_for(&custom)[5].contains(CLAUDE_SCROLL));
        assert!(!launch_for(&profile("/opt/bin/other"))[5].contains(CLAUDE_SCROLL));
    }

    #[test]
    fn keep_awake_follows_the_machine_and_the_profile() {
        let mut linux = mac();
        linux.keep_awake = Some(KeepAwake::SystemdInhibit {
            inhibit: "/usr/bin/systemd-inhibit".into(),
            what: InhibitWhat::Idle,
        });
        let launched = launch(&profile("claude"), "n100", "w", &linux).unwrap();
        assert_eq!(
            launched.argv[..5],
            [
                "/usr/bin/systemd-inhibit",
                "--what=idle",
                "--who=lan-c0d3r",
                "--why=Agent session w",
                "--mode=block"
            ]
        );
        assert_eq!(launched.awake, Awake::Idle);

        linux.keep_awake = None;
        let launched = launch(&profile("claude"), "n100", "w", &linux).unwrap();
        assert_eq!(launched.argv[0], "/bin/zsh");
        assert_eq!(launched.awake, Awake::No);

        let mut no_awake = profile("claude");
        no_awake.keep_awake = false;
        let launched = launch(&no_awake, "mini", "w", &mac()).unwrap();
        assert_eq!(launched.argv[0], "/bin/zsh");
        assert_eq!(launched.awake, Awake::No);
    }

    #[test]
    fn opencode_launch_uses_detected_path_and_no_remote_control() {
        let fields = builtin("opencode").unwrap();
        let profile = Profile {
            builtin: Some("opencode".into()),
            args: fields.args,
            ..profile("opencode")
        };
        let mut caps = mac();
        assert_eq!(
            launch(&profile, "mini", "oc-work", &caps).unwrap_err(),
            LaunchError::NotFound("opencode".into())
        );
        caps.tools.opencode = Some(Tool {
            path: "/Users/coder/.opencode/bin/opencode".into(),
            version: None,
        });
        let launched = launch(&profile, "mini", "oc-work", &caps).unwrap();
        assert_eq!(launched.argv[6], "/Users/coder/.opencode/bin/opencode");
        assert!(!launched.argv.iter().any(|arg| arg == "--remote-control"));
        assert!(!supports_remote_control(&profile));
        assert_eq!(launched.awake, Awake::Full);
    }

    #[test]
    fn copilot_launch_uses_detected_path_and_no_remote_control() {
        let fields = builtin("copilot").unwrap();
        let profile = Profile {
            builtin: Some("copilot".into()),
            args: fields.args,
            ..profile("copilot")
        };
        let mut caps = mac();
        assert_eq!(
            launch(&profile, "mini", "cp-work", &caps).unwrap_err(),
            LaunchError::NotFound("copilot".into())
        );
        caps.tools.copilot = Some(Tool {
            path: "/opt/homebrew/bin/copilot".into(),
            version: None,
        });
        let launched = launch(&profile, "mini", "cp-work", &caps).unwrap();
        assert_eq!(launched.argv[6..], ["/opt/homebrew/bin/copilot"]);
        assert_eq!(launched.remote_control, None);
        assert!(!supports_remote_control(&profile));
        assert_eq!(launched.awake, Awake::Full);
    }

    #[test]
    fn programs_shells_and_environment() {
        let error = launch(&profile("agy"), "mini", "w", &mac()).unwrap_err();
        assert_eq!(error, LaunchError::NotFound("agy".into()));
        assert!(error.to_string().contains("detect the machine again"));

        let launched = launch(&profile("codex"), "mini", "w", &mac()).unwrap();
        assert_eq!(
            launched.argv[6], "/Users/coder/.local/bin/codex",
            "a detected agent uses the path detection found"
        );
        let launched = launch(&profile("custom-agent"), "mini", "w", &mac()).unwrap();
        assert_eq!(
            launched.argv[6], "custom-agent",
            "a custom plain name is for the login shell to find"
        );
        let launched = launch(&profile("/opt/x/agent"), "mini", "w", &mac()).unwrap();
        assert_eq!(launched.argv[6], "/opt/x/agent");

        let mut fish = mac();
        fish.shell = Some("/opt/homebrew/bin/fish".into());
        fish.locale = None;
        let mut custom = profile("claude");
        custom.env = [
            ("LANG".to_string(), "es_ES.UTF-8".to_string()),
            ("EDITOR".to_string(), "vim".to_string()),
        ]
        .into();
        let launched = launch(&custom, "mini", "w", &fish).unwrap();
        assert_eq!(
            launched.argv[2], "/bin/sh",
            "fish does not read the -c line the same way"
        );
        assert_eq!(launched.env, ["EDITOR=vim", "LANG=es_ES.UTF-8"]);
        let launched = launch(&custom, "mini", "w", &mac()).unwrap();
        assert_eq!(
            launched.env,
            ["EDITOR=vim", "LANG=es_ES.UTF-8"],
            "the profile's LANG wins"
        );
    }

    #[tokio::test]
    async fn built_ins_are_stored_once_and_kept() {
        let db = Db::open_in_memory().unwrap();
        let profiles = db.list_profiles().await.unwrap();
        assert_eq!(
            profiles.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            [
                "Antigravity CLI",
                "Claude Code",
                "Codex CLI",
                "GitHub Copilot CLI",
                "OpenCode"
            ]
        );
        let claude = profiles.iter().find(|p| p.program == "claude").unwrap();
        assert_eq!(db.delete_profile(claude.id).await.unwrap(), Some(false));

        let custom = db
            .create_profile(input().validate().unwrap())
            .await
            .unwrap();
        assert!(matches!(
            db.create_profile(input().validate().unwrap()).await,
            Err(ProfileError::NameTaken)
        ));
        assert_eq!(
            db.get_profile(custom.id).await.unwrap().unwrap().args,
            ["--yolo"]
        );
        let mut changed = input().validate().unwrap();
        changed.env = [("A".to_string(), "b".to_string())].into();
        let updated = db
            .update_profile(custom.id, changed)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(updated.env.get("A").map(String::as_str), Some("b"));
        assert_eq!(db.delete_profile(custom.id).await.unwrap(), Some(true));
        assert_eq!(db.delete_profile(custom.id).await.unwrap(), None);

        db.call(|connection| add_missing_builtins(connection))
            .await
            .unwrap();
        assert_eq!(db.list_profiles().await.unwrap().len(), 5);
    }

    #[tokio::test]
    async fn a_taken_name_does_not_stop_a_new_built_in() {
        let db = Db::open_in_memory().unwrap();
        db.call(|connection| {
            connection.execute("DELETE FROM agent_profiles WHERE builtin = 'agy'", [])?;
            connection.execute(
                "INSERT INTO agent_profiles (name, program, args, folder, env, keep_awake, \
                 login_hint, remote_hint, created_at, updated_at) \
                 VALUES ('Antigravity CLI', 'agy', '[]', '~', '{}', 1, '', '', 0, 0)",
                [],
            )?;
            add_missing_builtins(connection)
        })
        .await
        .unwrap();
        let names: Vec<String> = db
            .list_profiles()
            .await
            .unwrap()
            .into_iter()
            .map(|p| p.name)
            .collect();
        assert_eq!(
            names,
            [
                "Antigravity CLI (2)",
                "Claude Code",
                "Codex CLI",
                "GitHub Copilot CLI",
                "OpenCode",
                "Antigravity CLI"
            ]
        );
    }

    #[test]
    fn remote_control_flag_is_toggled_per_profile_kind() {
        let mut claude = Profile {
            id: 1,
            builtin: Some("claude".into()),
            name: "Claude Code".into(),
            program: "claude".into(),
            args: vec![
                "--remote-control".into(),
                "{session} on {machine}".into(),
                "--model".into(),
                "opus".into(),
            ],
            folder: "~".into(),
            env: BTreeMap::new(),
            keep_awake: true,
            login_hint: String::new(),
            remote_hint: String::new(),
            created_at: 0,
            updated_at: 0,
        };
        assert!(supports_remote_control(&claude));
        assert!(has_remote_control(&claude.args));

        let off = with_remote_control(&claude, false);
        assert!(!has_remote_control(&off.args));
        assert_eq!(off.args, ["--model", "opus"]);

        let back_on = with_remote_control(&off, true);
        assert_eq!(
            back_on.args,
            [
                "--remote-control",
                "{session} on {machine}",
                "--model",
                "opus"
            ]
        );

        claude.args = vec!["--remote-control".into(), "custom".into()];
        assert_eq!(
            with_remote_control(&claude, true).args,
            ["--remote-control", "custom"]
        );

        let agy = Profile {
            builtin: Some("agy".into()),
            program: "/opt/homebrew/bin/agy".into(),
            args: vec!["--remote-control".into(), "--sandbox".into()],
            ..claude.clone()
        };
        assert!(supports_remote_control(&agy));
        assert_eq!(with_remote_control(&agy, false).args, ["--sandbox"]);
        assert_eq!(
            with_remote_control(&with_remote_control(&agy, false), true).args,
            ["--remote-control", "--sandbox"]
        );

        let other = Profile {
            builtin: None,
            program: "/bin/sh".into(),
            args: vec![],
            ..claude
        };
        assert!(!supports_remote_control(&other));
    }

    #[test]
    fn codex_quota_is_remaining_not_used() {
        let data = serde_json::json!({
            "primary":{"usedPercent":73,"windowDurationMins":300},
            "secondary":{"usedPercent":100,"windowDurationMins":10080}
        });
        let usage = codex_usage(&data);
        assert_eq!(usage.agent, "codex");
        let windows = &usage.groups[0].buckets;
        assert_eq!(windows[0].remaining_percent, 27);
        assert_eq!(windows[1].remaining_percent, 0);
        assert!(codex_usage(&serde_json::Value::Null).groups.is_empty());
    }

    #[test]
    fn claude_quota_requires_recent_valid_windows() {
        let sample = r#"{"at":1000,"rate_limits":{"five_hour":{"used_percentage":23.1,"resets_at":1100},"seven_day":{"used_percentage":100}}}"#;
        let usage = claude_usage(sample, 1050).unwrap();
        assert_eq!(usage.groups[0].buckets[0].remaining_percent, 77);
        assert_eq!(usage.groups[0].buckets[1].remaining_percent, 0);
        assert_eq!(
            claude_usage(sample, 1200).unwrap().groups[0].buckets.len(),
            1
        );
        assert!(claude_usage(sample, 2000).is_none());
        assert!(
            claude_usage(
                r#"{"at":1000,"rate_limits":{"five_hour":{"used_percentage":101}}}"#,
                1050
            )
            .is_none()
        );
        assert!(claude_usage("", 1050).is_none());
    }

    #[test]
    fn agy_usage_json_is_parsed() {
        let stdout = "some warning line\n\
            {\"status\":\"SUCCESS\",\"command\":{\"name\":\"usage\",\"data\":{\"description\":\"Shared\",\
            \"groups\":[{\"name\":\"Gemini Models\",\"description\":\"Gemini 4\",\"buckets\":[\
            {\"id\":\"gemini-5h\",\"name\":\"Five Hour\",\"window\":\"5h\",\"remaining_fraction\":0.174,\
            \"reset_time\":\"2026-12-18T18:23:44Z\"},\
            {\"id\":\"gemini-weekly\",\"name\":\"Weekly\",\"window\":\"weekly\",\"remaining_fraction\":1.2}\
            ]}]}}}\n";
        let usage = parse_agy_usage(stdout).unwrap();
        assert_eq!(usage.agent, "agy");
        assert_eq!(usage.groups.len(), 1);
        assert_eq!(usage.groups[0].buckets[0].remaining_percent, 17);
        assert_eq!(
            usage.groups[0].buckets[0].reset_time.as_deref(),
            Some("2026-12-18T18:23:44Z")
        );
        assert_eq!(usage.groups[0].buckets[1].remaining_percent, 100);
        assert!(parse_agy_usage("no json").is_err());
    }

    #[test]
    fn a_new_session_can_start_from_an_earlier_conversation() {
        let args = |key: &str, args: &[&str]| {
            let profile = Profile {
                builtin: Some(key.into()),
                args: args.iter().map(|arg| arg.to_string()).collect(),
                ..profile(key)
            };
            with_conversation_choice(&profile).map(|profile| profile.args.join(" "))
        };
        let resumed = |key, given| args(key, given).unwrap();
        assert_eq!(
            resumed("claude", &["--remote-control", "a"]),
            "--remote-control a --resume"
        );
        assert_eq!(resumed("copilot", &[]), "--resume");
        assert_eq!(resumed("codex", &["-m", "x"]), "resume -m x");
        assert_eq!(resumed("opencode", &[]), "--continue");
        assert_eq!(
            resumed("agy", &["--remote-control"]),
            "--remote-control --continue"
        );
        // What the profile already chooses stays.
        assert_eq!(args("claude", &["--resume=x"]), None);
        assert_eq!(args("codex", &["exec"]), None);
        assert_eq!(args("copilot", &["--connect"]), None);
        assert_eq!(args("opencode", &["--session", "x"]), None);

        let custom = |program: &str| Profile {
            builtin: None,
            args: vec![],
            ..profile(program)
        };
        assert!(with_conversation_choice(&custom("/opt/bin/claude")).is_some());
        assert!(with_conversation_choice(&custom("/bin/sh")).is_none());

        // The conversation has its own id: no new one is given to it.
        let claude = with_conversation_choice(&profile("claude")).unwrap();
        assert!(!with_initial_session_id(&claude, &new_uuid()).1);
    }

    #[test]
    fn session_id_and_resume_args_match_agent_kind() {
        let id = new_uuid();
        assert!(is_valid_session_id(&id));
        assert!(!is_valid_session_id("not-a-uuid"));

        let claude = Profile {
            id: 1,
            builtin: Some("claude".into()),
            name: "Claude Code".into(),
            program: "claude".into(),
            args: vec!["--remote-control".into(), "{session}".into()],
            folder: "~".into(),
            env: BTreeMap::new(),
            keep_awake: true,
            login_hint: String::new(),
            remote_hint: String::new(),
            created_at: 0,
            updated_at: 0,
        };
        let (started, attached) = with_initial_session_id(&claude, &id);
        assert!(attached);
        assert_eq!(started.args[..2], ["--session-id", id.as_str()]);
        // Does not double-attach when a resume/session flag is already present.
        assert!(!with_initial_session_id(&started, &id).1);

        assert_eq!(
            with_resume(&claude, Some(&id)).args[2..],
            ["--resume", id.as_str()]
        );
        assert_eq!(with_resume(&claude, None).args[2..], ["--continue"]);
        assert_eq!(with_resume(&claude, Some("bad")).args[2..], ["--continue"]);

        let agy = Profile {
            builtin: Some("agy".into()),
            program: "agy".into(),
            args: vec![],
            ..claude
        };
        assert!(!with_initial_session_id(&agy, &id).1);
        assert_eq!(with_resume(&agy, Some(&id)).args, ["--continue"]);
    }
}
