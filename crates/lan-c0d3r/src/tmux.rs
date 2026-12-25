//! tmux sessions on a machine, as its SSH user: create, list, attach, kill,
//! and for agents, restart and the links in their output.
//!
//! Session names are strict (STACK.md, security invariant 11), and commands
//! name a session as `=NAME`, which tmux matches exactly: plain `NAME` would
//! also match a longer name that starts with it. Window and pane commands
//! take `=NAME:`, the session's current window (`=NAME` alone would be read
//! as a window name).

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::agents::{Awake, Launch};
use crate::remote::{QuoteError, RemoteCommand, Script};
use crate::ssh::{Session, SshError};

const TIMEOUT: Duration = Duration::from_secs(15);

/// What `list-sessions` prints per session. The name goes last, so a name
/// with `|` in it (made outside lan-c0d3r) cannot shift the other fields.
/// The pane fields are those of the session's current pane; `@lc_profile`
/// and `@lc_awake` are set by lan-c0d3r when it starts an agent.
const LIST_FORMAT: &str = "#{session_created}|#{session_activity}|#{session_attached}|\
                           #{session_windows}|#{pane_dead}|#{pane_dead_status}|#{@lc_profile}|\
                           #{@lc_awake}|#{@lc_remote}|#{@lc_session_id}|#{@lc_claude_quota}|#{session_name}";

/// Starts a session: `/bin/sh -s -- TMUX NAME FOLDER PROFILE AWAKE REMOTE SESSION_ID ARGS…`.
/// `ARGS` are `new-session`'s: `-e NAME=VALUE` options, then the agent's
/// command (none for the user's shell). With a profile, the pane stays when
/// the agent exits, so its exit status can be read, and the session records
/// the profile, how it is kept awake, and (when applicable) `@lc_remote` and
/// `@lc_session_id`. tmux runs the whole command list before it reaps a child,
/// so an agent that exits at once is kept too. Exits with 3 when the folder is
/// not there.
pub const NEW_SESSION: &str = r#"set -eu
tmux=$1 name=$2 folder=$3 profile=$4 awake=$5 remote=$6 session_id=$7
shift 7
raw_folder=$folder
case $folder in
  "~") folder=$HOME ;;
  "~/"*) folder=$HOME/${folder#"~/"} ;;
esac
if [ "$raw_folder" = "~/c0d3r" ] && [ ! -e "$folder" ]; then
  mkdir -p "$folder"
fi
if [ ! -d "$folder" ]; then
  echo "$folder is not a folder on this machine" >&2
  exit 3
fi
# A pane keeps the history limit it was made with, so the session starts with
# a stand-in, and its real pane replaces it once the limit is set.
"$tmux" new-session -d -s "$name" -c "$folder" cat
trap '"$tmux" kill-session -t "=$name" 2>/dev/null || true' EXIT
"$tmux" set-option -t "=$name:" mouse on
limit=$("$tmux" show-options -gqv history-limit)
if [ "${limit:-0}" -lt 10000 ]; then
  "$tmux" set-option -t "=$name:" history-limit 10000
fi
while [ "${1-}" = "-e" ]; do
  "$tmux" set-environment -t "=$name:" "${2%%=*}" "${2#*=}"
  shift 2
done
if [ -z "$profile" ]; then
  "$tmux" new-window -k -t "=$name:^" -c "$folder" "$@"
else
  "$tmux" new-window -k -t "=$name:^" -c "$folder" "$@" \; \
    set-option -w -t "=$name:" remain-on-exit on \; \
    set-option -t "=$name:" @lc_profile "$profile" \; \
    set-option -t "=$name:" @lc_awake "$awake" \; \
    set-option -t "=$name:" @lc_remote "$remote" \; \
    set-option -t "=$name:" @lc_session_id "$session_id"
fi
trap - EXIT
"#;

/// Reads some rows of a pane: its history first, then its screen, counted
/// from the oldest row tmux keeps. Prints what the pane is, then what tmux
/// answered in one go: how long the history was, `CHECK` rows the reader
/// already knows, and the rows asked for.
///
/// Output that arrives meanwhile moves the rows; tmux takes only positions
/// counted from the screen, so it tries again when that happened, and in the
/// end reads some more rows above and says where they really start.
pub const HISTORY: &str = r#"set -eu
tmux=$1 name=$2 pane=$3 col=$4 row=$5 from=$6 count=$7 check=$8 checks=$9 peek=${10}
format='#{pane_id}|#{pane_left}|#{pane_top}|#{pane_width}|#{pane_height}|#{pane_active}|#{window_zoomed_flag}|#{alternate_on}|#{mouse_any_flag}|#{pane_in_mode}|#{mouse}|#{history_limit}|#{status}|#{status-position}'
panes=$("$tmux" list-panes -t "=$name:" -F "$format")
# bash 3.2, macOS's /bin/sh, cannot read a `case` inside `$(…)`: a function can.
choose() {
  active='' hit=''
  while IFS='|' read -r id left top width height current zoomed alternate any mode mouse limit status position; do
    bar=0
    if [ "$position" = top ]; then
      case $status in
        off) ;;
        on) bar=1 ;;
        *) bar=$status ;;
      esac
    fi
    top=$((top + bar))
    line="$id|$left|$top|$width|$height|${alternate:-0}|${any:-0}|${mode:-0}|${mouse:-0}|$limit"
    if [ "$current" = 1 ]; then active=$line; fi
    if [ -n "$pane" ]; then
      if [ "$id" = "$pane" ]; then hit=$line; fi
    elif [ "$zoomed" != 1 ] && [ "$col" -ge "$left" ] && [ "$col" -lt $((left + width)) ] &&
      [ "$row" -ge "$top" ] && [ "$row" -lt $((top + height)) ]; then
      hit=$line
    fi
  done
  if [ -z "$hit" ] && [ -z "$pane" ]; then hit=$active; fi
  printf '%s' "$hit"
}
found=$(printf '%s\n' "$panes" | choose)
if [ -z "$found" ]; then
  echo "can't find pane" >&2
  exit 1
fi
IFS='|' read -r id left top width height alternate any mode mouse limit <<EOF
$found
EOF
size() { "$tmux" display-message -p -t "$id" '#{history_size}'; }
if [ "$peek" = 1 ] || [ "$alternate" = 1 ] || [ "$mode" != 0 ] || { [ "$any" = 1 ] && [ "$mouse" = 1 ]; }; then
  printf '%s|0|0|0\n' "$found"
  size
  exit 0
fi
capture() {
  if [ "$checks" -gt 0 ]; then
    "$tmux" -u display-message -p -t "$id" '#{history_size}' \; \
      capture-pane -e -p "$@" -t "$id" -S "$((check - before))" -E "$((check + checks - 1 - before))" \; \
      capture-pane -e -p "$@" -t "$id" -S "$((start - before))" -E "$((end - before))"
  else
    "$tmux" -u display-message -p -t "$id" '#{history_size}' \; \
      capture-pane -e -p "$@" -t "$id" -S "$((start - before))" -E "$((end - before))"
  fi
}
try=0
while :; do
  before=$(size)
  last=$((before + height - 1))
  if [ "$checks" -gt 0 ] && [ $((check + checks - 1)) -gt "$last" ]; then checks=0; fi
  if [ -n "$from" ]; then start=$from; else start=$((before + height - count)); fi
  end=$((start + count - 1))
  if [ "$end" -gt "$last" ]; then end=$last; fi
  if [ "$try" -ge 3 ]; then start=$((start - 500)); fi
  if [ "$start" -lt 0 ]; then start=0; fi
  if [ "$start" -gt "$end" ]; then start=$end; fi
  # -N keeps the spaces that end a row, for their colours; older tmux lack it.
  out=$(capture -N 2>/dev/null) || out=$(capture)
  after=$(printf '%s\n' "$out" | head -n 1)
  if [ "$after" = "$before" ] || [ "$try" -ge 3 ]; then break; fi
  try=$((try + 1))
done
moved=$((after - before))
printf '%s|%s|%s|%s\n%s\n' "$found" "$((start + moved))" "$((end - start + 1))" "$checks" "$out"
"#;

/// Replaces a session's pane command with `ARGS…` (killing any running
/// process), keeping its current directory when it still exists, and updates
/// `@lc_remote`.
pub const RELAUNCH_SESSION: &str = r#"set -eu
tmux=$1 name=$2 remote=$3
shift 3
dir=$("$tmux" display-message -p -t "=$name:" '#{pane_current_path}')
if [ -n "$dir" ] && [ -d "$dir" ]; then
  exec "$tmux" respawn-pane -k -t "=$name:" -c "$dir" "$@" \; \
    set-option -t "=$name:" @lc_remote "$remote"
fi
exec "$tmux" respawn-pane -k -t "=$name:" "$@" \; \
  set-option -t "=$name:" @lc_remote "$remote"
"#;

/// How many lines of a session's output `links` reads.
const LINK_LINES: u32 = 2000;
const MAX_LINKS: usize = 20;
const MAX_LINK: usize = 4000;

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
    /// `false` once the program in the current pane has exited (agents only:
    /// a shell's session ends with its shell).
    pub running: bool,
    /// Once exited; tmux can take a moment to know it.
    pub exit_status: Option<i32>,
    /// The agent profile the session was started with.
    pub profile: Option<i64>,
    /// `full`, `idle` or `no`, for agent sessions.
    pub keep_awake: Option<&'static str>,
    /// Whether `--remote-control` was requested for this session (`null` when
    /// unset or unsupported).
    pub remote_control: Option<bool>,
    /// Pre-assigned agent session UUID (currently `claude` only), stored in
    /// `@lc_session_id` so relaunches can resume the exact conversation.
    #[serde(skip_serializing)]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claude_usage: Option<crate::agents::AgentUsage>,
}

#[derive(Debug)]
pub enum TmuxError {
    Ssh(SshError),
    /// A session with that name already exists.
    Exists,
    /// No session has that name.
    NotFound,
    /// The folder to start in is not there.
    NoFolder(String),
    /// Restarting a session whose program still runs.
    StillRunning,
    /// tmux failed: what it said.
    Failed(String),
}

impl std::fmt::Display for TmuxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TmuxError::Ssh(error) => error.fmt(f),
            TmuxError::Exists => f.write_str("a session with that name already exists"),
            TmuxError::NotFound => f.write_str("no session has that name"),
            TmuxError::NoFolder(message) => f.write_str(message),
            TmuxError::StillRunning => f.write_str("the session's program is still running"),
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

/// The session's current window or pane.
fn current(name: &str) -> String {
    format!("={name}:")
}

/// tmux reads an argument that ends in `;` as the end of a command, and one
/// that ends in `\;` as ending in `;`: so a `\` goes before a final `;`.
pub fn escape_semicolon(arg: &str) -> String {
    match arg.strip_suffix(';') {
        Some(rest) => format!("{rest}\\;"),
        None => arg.to_string(),
    }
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

/// What a new session runs, besides its name and folder.
#[derive(Debug, Default)]
pub struct NewSession<'a> {
    /// `NAME=VALUE` for the session's environment.
    pub env: &'a [String],
    /// An agent: its profile id and how it is launched. `None`: the shell.
    pub agent: Option<(i64, &'a Launch)>,
    /// Optional pre-assigned agent session UUID saved as `@lc_session_id`.
    pub session_id: Option<&'a str>,
}

/// The `NEW_SESSION` script with its arguments.
pub fn new_session_script(
    tmux: &str,
    name: &str,
    folder: &str,
    session: &NewSession<'_>,
) -> Result<Script, QuoteError> {
    let profile = session
        .agent
        .map(|(id, _)| id.to_string())
        .unwrap_or_default();
    let awake = session
        .agent
        .map(|(_, launch)| launch.awake.as_str())
        .unwrap_or("");
    let remote = match session.agent.and_then(|(_, launch)| launch.remote_control) {
        Some(true) => "on",
        Some(false) => "off",
        None => "",
    };
    let session_id = session.session_id.unwrap_or("");
    let mut args: Vec<String> = vec![
        tmux.into(),
        name.into(),
        folder.into(),
        profile,
        awake.into(),
        remote.into(),
        session_id.into(),
    ];
    for pair in session.env {
        args.push("-e".into());
        args.push(escape_semicolon(pair));
    }
    if let Some((_, launch)) = session.agent {
        args.extend(launch.argv.iter().map(|arg| escape_semicolon(arg)));
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    Script::new(NEW_SESSION, &args)
}

/// Runs an exited agent's command again.
pub fn respawn_command(tmux: &str, name: &str) -> Result<RemoteCommand, QuoteError> {
    RemoteCommand::found_program(tmux)?
        .flag("respawn-pane")
        .flag("-t")
        .arg(&current(name))
}

/// Resolve the active pane on every request, including saves.
pub async fn working_directory(
    session: &Session,
    tmux: &str,
    name: &str,
) -> Result<String, TmuxError> {
    let command = RemoteCommand::found_program(tmux)?
        .flag("display-message")
        .flag("-p")
        .flag("-t")
        .arg(&current(name))?
        .arg("#{pane_current_path}")?;
    let output = session.exec(&command, None, TIMEOUT).await?;
    if !output.success() || output.truncated {
        return Err(TmuxError::NotFound);
    }
    let path = String::from_utf8(output.stdout).map_err(|_| TmuxError::NotFound)?;
    Ok(path
        .strip_suffix('\n')
        .filter(|p| p.starts_with('/') && !p.contains(char::is_control))
        .ok_or(TmuxError::NotFound)?
        .to_owned())
}

/// The session's width, then its recent output with wrapped lines joined.
pub fn capture_command(tmux: &str, name: &str) -> Result<RemoteCommand, QuoteError> {
    RemoteCommand::found_program(tmux)?
        .flag("display-message")
        .flag("-p")
        .flag("-t")
        .arg(&current(name))?
        .arg("#{pane_width}")?
        .arg(";")?
        .flag("capture-pane")
        .flag("-p")
        .flag("-J")
        .flag("-t")
        .arg(&current(name))?
        .flag("-S")
        .arg(&format!("-{LINK_LINES}"))
}

/// Rows of a pane, as the browser asks for them while it scrolls.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct HistoryQuery {
    /// The browser's number for the answer.
    pub id: u32,
    /// The pane (`%N`) of an earlier answer; otherwise the one at `col`, `row`.
    #[serde(default)]
    pub pane: Option<String>,
    #[serde(default)]
    pub col: u32,
    #[serde(default)]
    pub row: u32,
    /// The first row, counted from the oldest; otherwise the last `count` rows.
    #[serde(default)]
    pub from: Option<u32>,
    pub count: u32,
    /// `checks` rows from here come as well: they tell whether tmux dropped
    /// old rows since, which moves all the others.
    #[serde(default)]
    pub check: u32,
    #[serde(default)]
    pub checks: u32,
    /// Only what the pane is, no rows.
    #[serde(default)]
    pub peek: bool,
}

/// The most rows in one answer.
const MAX_ROWS: u32 = 1000;
const MAX_CHECKS: u32 = 50;
/// More than any history; keeps the script's sums in range.
const MAX_POSITION: u32 = 100_000_000;

impl HistoryQuery {
    pub fn is_valid(&self) -> bool {
        let pane = self.pane.as_deref().is_none_or(|pane| {
            pane.strip_prefix('%').is_some_and(|number| {
                (1..=9).contains(&number.len()) && number.bytes().all(|b| b.is_ascii_digit())
            })
        });
        pane && (1..=MAX_ROWS).contains(&self.count)
            && self.checks <= MAX_CHECKS
            && [self.col, self.row, self.from.unwrap_or(0), self.check]
                .iter()
                .all(|position| *position <= MAX_POSITION)
    }
}

/// A pane and some of its rows, with their colours as escape sequences.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct History {
    pub pane: String,
    /// Where the pane is on the terminal, a status bar on top included.
    pub left: u32,
    pub top: u32,
    pub width: u32,
    pub height: u32,
    /// A full-screen program: it leaves no history.
    pub alternate: bool,
    /// The program asked for the mouse, tmux passes it on, and the pane is in
    /// one of tmux's modes.
    pub program_mouse: bool,
    pub tmux_mouse: bool,
    pub mode: bool,
    /// Rows above the screen, and the most that tmux keeps.
    pub size: u32,
    pub limit: u32,
    /// Where `rows` start.
    pub from: u32,
    pub rows: Vec<String>,
    pub checked: Vec<String>,
}

pub fn history_script(tmux: &str, name: &str, query: &HistoryQuery) -> Result<Script, QuoteError> {
    let from = query.from.map(|from| from.to_string()).unwrap_or_default();
    Script::new(
        HISTORY,
        &[
            tmux,
            name,
            query.pane.as_deref().unwrap_or(""),
            &query.col.to_string(),
            &query.row.to_string(),
            &from,
            &query.count.to_string(),
            &query.check.to_string(),
            &query.checks.to_string(),
            if query.peek { "1" } else { "0" },
        ],
    )
}

/// Reads what `HISTORY` printed.
pub fn parse_history(stdout: &str) -> Option<History> {
    let mut lines = stdout.split('\n');
    let fields: Vec<&str> = lines.next()?.split('|').collect();
    let [pane, numbers @ ..] = fields.as_slice() else {
        return None;
    };
    let numbers: Vec<u32> = numbers
        .iter()
        .map(|field| field.parse().ok())
        .collect::<Option<_>>()?;
    let [
        left,
        top,
        width,
        height,
        alternate,
        program,
        mode,
        mouse,
        limit,
        from,
        count,
        checks,
    ] = numbers[..]
    else {
        return None;
    };
    let size = lines.next()?.parse().ok()?;
    // The shell drops the empty rows at the end.
    let mut take = |count: u32| -> Vec<String> {
        (0..count)
            .map(|_| lines.next().unwrap_or("").to_owned())
            .collect()
    };
    let checked = take(checks.min(MAX_CHECKS));
    let rows = take(count.min(2 * MAX_ROWS));
    Some(History {
        pane: pane.to_string(),
        left,
        top,
        width,
        height,
        alternate: alternate != 0,
        program_mouse: program != 0,
        tmux_mouse: mouse != 0,
        mode: mode != 0,
        size,
        limit,
        from,
        rows,
        checked,
    })
}

pub async fn history(
    session: &Session,
    tmux: &str,
    name: &str,
    query: &HistoryQuery,
) -> Result<History, TmuxError> {
    let script = history_script(tmux, name, query)?;
    let output = session.run_script(&script, TIMEOUT).await?;
    if !output.success() {
        let stderr = output.stderr_summary();
        if stderr.contains("can't find") || no_server(&stderr) {
            return Err(TmuxError::NotFound);
        }
        return Err(TmuxError::Failed(stderr));
    }
    if output.truncated {
        return Err(TmuxError::Failed("the history is too large".into()));
    }
    parse_history(&output.stdout_text())
        .ok_or_else(|| TmuxError::Failed("could not read the history".into()))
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

/// Reads `list-sessions` output. Sessions whose names lan-c0d3r would not
/// make are left out: it cannot name them safely.
pub fn parse_list(stdout: &str) -> Vec<TmuxSession> {
    let mut sessions: Vec<TmuxSession> = stdout
        .lines()
        .filter_map(|line| {
            let mut fields = line.splitn(12, '|');
            let created_at = fields.next()?.parse().ok()?;
            let activity_at = fields.next()?.parse().ok()?;
            let attached = fields.next()?.parse().ok()?;
            let windows = fields.next()?.parse().ok()?;
            let dead = fields.next()? == "1";
            let exit_status = fields.next()?.parse().ok();
            let profile = fields.next()?.parse().ok().filter(|id: &i64| *id > 0);
            let keep_awake = match fields.next()? {
                "full" => Some(Awake::Full.as_str()),
                "idle" => Some(Awake::Idle.as_str()),
                "no" => Some(Awake::No.as_str()),
                _ => None,
            };
            let remote_control = match fields.next()? {
                "on" => Some(true),
                "off" => Some(false),
                _ => None,
            };
            let raw_session_id = fields.next()?;
            let session_id = crate::agents::is_valid_session_id(raw_session_id)
                .then(|| raw_session_id.to_string());
            let sample = fields.next()?;
            let name = fields.next()?;
            is_valid_name(name).then(|| TmuxSession {
                name: name.to_string(),
                created_at,
                activity_at,
                attached,
                windows,
                running: !dead,
                exit_status: if dead { exit_status } else { None },
                profile,
                keep_awake,
                remote_control,
                session_id,
                claude_usage: if !dead && profile.is_some() && !sample.is_empty() {
                    crate::agents::claude_usage(sample, crate::db::unix_now())
                } else {
                    None
                },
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

pub async fn create(
    session: &Session,
    tmux: &str,
    name: &str,
    folder: &str,
    new: &NewSession<'_>,
) -> Result<(), TmuxError> {
    let script = new_session_script(tmux, name, folder, new)?;
    let output = session.run_script(&script, TIMEOUT).await?;
    if output.success() {
        return Ok(());
    }
    let stderr = output.stderr_summary();
    if output.status == Some(3) {
        return Err(TmuxError::NoFolder(stderr));
    }
    if stderr.contains("duplicate session") {
        return Err(TmuxError::Exists);
    }
    Err(TmuxError::Failed(stderr))
}

/// Runs an exited agent's command again, in the same pane.
pub async fn respawn(session: &Session, tmux: &str, name: &str) -> Result<(), TmuxError> {
    let output = session
        .exec(&respawn_command(tmux, name)?, None, TIMEOUT)
        .await?;
    if output.success() {
        return Ok(());
    }
    let stderr = output.stderr_summary();
    if stderr.contains("still active") {
        return Err(TmuxError::StillRunning);
    }
    if stderr.contains("can't find") || no_server(&stderr) {
        return Err(TmuxError::NotFound);
    }
    Err(TmuxError::Failed(stderr))
}

/// Replaces a session's pane command with `launch` (killing any running
/// process first) and records `@lc_remote`.
pub async fn relaunch(
    session: &Session,
    tmux: &str,
    name: &str,
    launch: &Launch,
) -> Result<(), TmuxError> {
    let remote = match launch.remote_control {
        Some(true) => "on",
        Some(false) => "off",
        None => "",
    };
    let mut args: Vec<String> = vec![tmux.into(), name.into(), remote.into()];
    args.extend(launch.argv.iter().map(|arg| escape_semicolon(arg)));
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let script = Script::new(RELAUNCH_SESSION, &refs)?;
    let output = session.run_script(&script, TIMEOUT).await?;
    if output.success() {
        return Ok(());
    }
    let stderr = output.stderr_summary();
    if stderr.contains("can't find") || no_server(&stderr) {
        return Err(TmuxError::NotFound);
    }
    Err(TmuxError::Failed(stderr))
}

/// The web links in a session's recent output, the latest first.
pub async fn links(session: &Session, tmux: &str, name: &str) -> Result<Vec<String>, TmuxError> {
    let output = session
        .exec(&capture_command(tmux, name)?, None, TIMEOUT)
        .await?;
    if !output.success() {
        let stderr = output.stderr_summary();
        if stderr.contains("can't find") || no_server(&stderr) {
            return Err(TmuxError::NotFound);
        }
        return Err(TmuxError::Failed(stderr));
    }
    let text = output.stdout_text();
    let (width, captured) = text.split_once('\n').unwrap_or((&text, ""));
    Ok(find_links(captured, width.trim().parse().unwrap_or(0)))
}

/// A character that can be part of a URL (RFC 3986), minus `'`, which
/// output uses to quote one.
fn url_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "-._~:/?#[]@!$&()*+,;=%".contains(c)
}

/// The `http` and `https` URLs in `text`, the latest first, each once.
///
/// tmux has already joined the lines the terminal wrapped. A program can
/// also break a long URL itself, at the screen's edge: so a URL that reaches
/// the last column goes on into the next line when that line carries on at
/// the same indent.
pub fn find_links(text: &str, width: usize) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    let mut found: Vec<String> = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        let mut rest = line;
        let mut skip_to = index + 1;
        while let Some(start) = ["https://", "http://"]
            .iter()
            .filter_map(|scheme| rest.find(scheme))
            .min()
        {
            let before = &rest[..start];
            let mut url: String = rest[start..].chars().take_while(|c| url_char(*c)).collect();
            rest = &rest[start + url.len()..];
            // At the edge: carry on into the next lines.
            let column = line.chars().count() - rest.chars().count();
            let indent = if before.trim().is_empty() && rest.is_empty() {
                line.chars().count() - url.chars().count()
            } else {
                0
            };
            let mut next = skip_to;
            let mut at_edge = rest.is_empty() && width > 0 && column >= width;
            while at_edge && next < lines.len() {
                let following = lines[next];
                let Some(body) = following.get(indent..) else {
                    break;
                };
                if following[..indent].chars().any(|c| c != ' ')
                    || !body.starts_with(|c: char| url_char(c))
                {
                    break;
                }
                let more: String = body.chars().take_while(|c| url_char(*c)).collect();
                at_edge = more.len() == body.len() && following.chars().count() >= width;
                url.push_str(&more);
                next += 1;
            }
            if next > skip_to {
                skip_to = next;
            }
            let url = trim_url(&url);
            if url.len() > "https://".len() && url.len() <= MAX_LINK {
                found.retain(|seen| seen != url);
                found.push(url.to_string());
            }
        }
        index = skip_to;
    }
    found.reverse();
    found.truncate(MAX_LINKS);
    found
}

/// Drops what usually ends a sentence rather than a URL: final punctuation,
/// and closing brackets that were not opened in it.
fn trim_url(url: &str) -> &str {
    let mut url = url;
    loop {
        let Some(last) = url.chars().last() else {
            return url;
        };
        let unopened = |open: char, close: char| {
            last == close && url.matches(close).count() > url.matches(open).count()
        };
        if ".,;:!?".contains(last) || unopened('(', ')') || unopened('[', ']') {
            url = &url[..url.len() - 1];
        } else {
            return url;
        }
    }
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
    fn commands_for_agents() {
        let tmux = "/usr/bin/tmux";
        assert_eq!(
            respawn_command(tmux, "work").unwrap().as_str(),
            "'/usr/bin/tmux' respawn-pane -t '=work:'"
        );
        assert_eq!(
            capture_command(tmux, "work").unwrap().as_str(),
            "'/usr/bin/tmux' display-message -p -t '=work:' '#{pane_width}' ';' capture-pane -p \
             -J -t '=work:' -S '-2000'"
        );
        assert_eq!(escape_semicolon("a;"), "a\\;");
        assert_eq!(escape_semicolon("a\\;"), "a\\\\;");
        assert_eq!(escape_semicolon("a;b"), "a;b");

        let launch = Launch {
            env: vec![],
            argv: vec!["/bin/zsh".into(), "-c".into(), "x;".into()],
            awake: Awake::Full,
            remote_control: Some(true),
        };
        let env = ["LANG=C.UTF-8".to_string()];
        let script = new_session_script(
            tmux,
            "work",
            "~/code",
            &NewSession {
                env: &env,
                agent: Some((7, &launch)),
                session_id: Some("11111111-2222-4333-8444-555555555555"),
            },
        )
        .unwrap();
        assert_eq!(script.body, NEW_SESSION);
        assert_eq!(
            script.command.as_str(),
            "/bin/sh -s -- '/usr/bin/tmux' 'work' '~/code' '7' 'full' 'on' \
             '11111111-2222-4333-8444-555555555555' '-e' 'LANG=C.UTF-8' \
             '/bin/zsh' '-c' 'x'\\\\';'"
        );
        let shell = new_session_script(tmux, "work", "~", &NewSession::default()).unwrap();
        assert_eq!(
            shell.command.as_str(),
            "/bin/sh -s -- '/usr/bin/tmux' 'work' '~' '' '' '' ''"
        );
    }

    #[test]
    fn claude_samples_stay_with_their_running_pane() {
        let now = crate::db::unix_now();
        let sample =
            format!(r#"{{"at":{now},"rate_limits":{{"five_hour":{{"used_percentage":28}}}}}}"#);
        let sessions = parse_list(&format!(
            "{now}|{now}|0|1|0||1|no|off||{sample}|cc-a\n\
             {now}|{now}|0|1|0||1|no|off|||cc-b\n\
             {now}|{now}|0|1|1||1|no|off||{sample}|cc-c\n"
        ));
        let quota = sessions[0].claude_usage.as_ref().unwrap();
        assert_eq!(quota.groups[0].buckets[0].remaining_percent, 72);
        assert!(sessions[1].claude_usage.is_none());
        assert!(sessions[2].claude_usage.is_none());
    }

    #[test]
    fn lists_are_parsed_and_odd_names_left_out() {
        let stdout = "1700000000|1700000100|2|3|0|||||||work\n\
                      1700000000|1700000000|0|1|0|||||||with space\n\
                      1700000000|1700000000|0|1|0|||||||a|b\n\
                      garbage\n\
                      1600000000|1600000000|0|1|1|3|7|full|on|11111111-2222-4333-8444-555555555555||alpha\n\
                      1600000000|1600000000|0|1|0||x|odd|off|bad-id||beta\n";
        let sessions = parse_list(stdout);
        assert_eq!(
            sessions.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            ["alpha", "beta", "work"]
        );
        assert_eq!(
            sessions[2],
            TmuxSession {
                name: "work".into(),
                created_at: 1700000000,
                activity_at: 1700000100,
                attached: 2,
                windows: 3,
                running: true,
                exit_status: None,
                profile: None,
                keep_awake: None,
                remote_control: None,
                session_id: None,
                claude_usage: None,
            }
        );
        assert!(!sessions[0].running);
        assert_eq!(sessions[0].exit_status, Some(3));
        assert_eq!(sessions[0].profile, Some(7));
        assert_eq!(sessions[0].keep_awake, Some("full"));
        assert_eq!(sessions[0].remote_control, Some(true));
        assert_eq!(
            sessions[0].session_id.as_deref(),
            Some("11111111-2222-4333-8444-555555555555")
        );
        assert_eq!(
            (
                sessions[1].profile,
                sessions[1].keep_awake,
                sessions[1].remote_control,
                sessions[1].session_id.as_deref(),
            ),
            (None, None, Some(false), None)
        );
    }

    #[test]
    fn links_are_found_whole() {
        let text = "Browse to https://claude.ai/oauth/authorize?code=true&x=1.\n\
                    (see https://example.com/a_(b)) and http://old.example/x, then\n\
                    https://claude.ai/oauth/authorize?code=true&x=1\n\
                    no link: https:// nor ftp://x.y\n";
        assert_eq!(
            find_links(text, 80),
            [
                "https://claude.ai/oauth/authorize?code=true&x=1",
                "http://old.example/x",
                "https://example.com/a_(b)",
            ]
        );

        // Broken by the program at the screen's edge (20 columns), indented.
        let broken = "  https://example.co\n  m/abcdefghijklmnop\n  /xyz\nnext line\n";
        assert!(broken.lines().take(2).all(|line| line.len() == 20));
        assert_eq!(
            find_links(broken, 20),
            ["https://example.com/abcdefghijklmnop/xyz"]
        );
        // Not at the edge: the next line is not part of it.
        let short = "https://example.com\nfoo\n";
        assert_eq!(find_links(short, 80), ["https://example.com"]);
        assert_eq!(find_links(short, 0), ["https://example.com"]);
        // A box border after the URL ends it.
        assert_eq!(
            find_links("\u{2502} https://example.com/x \u{2502}\n", 30),
            ["https://example.com/x"]
        );
        let many: String = (0..30)
            .map(|n| format!("https://example.com/{n}\n"))
            .collect();
        let links = find_links(&many, 80);
        assert_eq!(links.len(), MAX_LINKS);
        assert_eq!(links[0], "https://example.com/29");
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

    /// Runs a fixed script as `Session::run_script` does: on standard input.
    fn run_script(script: &Script, dir: &std::path::Path) -> (Option<i32>, String) {
        let output = script_output(script, dir);
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    }

    fn script_output(script: &Script, dir: &std::path::Path) -> std::process::Output {
        use std::io::Write;
        // Machines have other shells: macOS's /bin/sh is bash 3.2.
        let command = match std::env::var("LAN_C0D3R_TEST_SH") {
            Ok(shell) => script.command.as_str().replacen("/bin/sh", &shell, 1),
            Err(_) => script.command.as_str().to_string(),
        };
        let mut child = Command::new("sh")
            .arg("-c")
            .arg(command)
            .env("TMUX_TMPDIR", dir)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(script.body.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    }

    /// A folder for a tmux server of the test's own (`TMUX_TMPDIR`): the
    /// server is stopped and the folder removed even if the test fails, or
    /// a session left to remain on exit would keep its server running.
    struct TmuxDir {
        tmux: String,
        path: std::path::PathBuf,
    }

    impl TmuxDir {
        fn new(tmux: &str, name: &str) -> TmuxDir {
            let path =
                std::env::temp_dir().join(format!("lan-c0d3r-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            TmuxDir {
                tmux: tmux.to_string(),
                path,
            }
        }
    }

    impl Drop for TmuxDir {
        fn drop(&mut self) {
            let _ = Command::new(&self.tmux)
                .arg("kill-server")
                .env("TMUX_TMPDIR", &self.path)
                .output();
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn installed_tmux() -> Option<String> {
        let found = Command::new("sh")
            .arg("-c")
            .arg("command -v tmux")
            .output()
            .ok()?;
        let tmux = String::from_utf8_lossy(&found.stdout).trim().to_string();
        (!tmux.is_empty()).then_some(tmux)
    }

    fn wait_for(mut check: impl FnMut() -> bool) -> bool {
        for _ in 0..200 {
            if check() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }

    #[test]
    fn claude_hook_only_publishes_quota_to_its_own_pane() {
        let Some(tmux) = installed_tmux() else { return };
        let server = TmuxDir::new(&tmux, "quota");
        let run = |cmd: &str, args: &[&str]| {
            let out = Command::new(cmd)
                .args(args)
                .current_dir(&server.path)
                .env_remove("TMUX")
                .env("TMUX_TMPDIR", &server.path)
                .env("TMUX_PANE", "%0")
                .env("HOME", &server.path)
                .env_remove("CLAUDE_CONFIG_DIR")
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8(out.stdout).unwrap()
        };
        run(&tmux, &["new-session", "-d", "-s", "cc", "sleep 60"]);
        run(&tmux, &["set-option", "-t", "=cc:", "@lc_profile", "7"]);
        let fields = crate::agents::builtin("claude").unwrap();
        let mut profile = crate::agents::Profile {
            id: 7,
            builtin: Some("claude".into()),
            name: fields.name,
            program: "/bin/claude".into(),
            args: vec!["--continue".into()],
            folder: "~".into(),
            env: Default::default(),
            keep_awake: false,
            login_hint: String::new(),
            remote_hint: String::new(),
            created_at: 0,
            updated_at: 0,
        };
        let launch = |profile: &crate::agents::Profile| {
            crate::agents::launch(profile, "box", "cc", &Default::default()).unwrap()
        };
        let argv = launch(&profile).argv;
        // Stand in for Claude and report its argv, one argument per line.
        let script = format!("claude() {{ printf '%s\\n' \"$@\"; }}; {}", argv[3]);
        let capture = || run("sh", &["-c", &script, "claude", &argv[5], &argv[6]]);
        let printed = capture();
        let mut lines = printed.lines();
        assert_eq!(lines.next(), Some("--settings"));
        let settings: serde_json::Value = serde_json::from_str(lines.next().unwrap()).unwrap();
        assert_eq!(lines.next(), Some("--continue"));
        let hook = settings["statusLine"]["command"].as_str().unwrap();
        let publish = |json: &str| {
            run(
                "sh",
                &[
                    "-c",
                    "printf '%s' \"$1\" | sh -c \"$2\"",
                    "test",
                    json,
                    hook,
                ],
            );
            run(&tmux, &["list-sessions", "-F", LIST_FORMAT])
        };
        let sample = publish(
            r#"{"cwd":"private|folder","rate_limits": {
          "five_hour":{"used_percentage":12.5},"seven_day":{"used_percentage":99}
        },"model":{"id":"private"}}"#,
        );
        assert!(!sample.contains("private"));
        let parsed = parse_list(&sample);
        let buckets = &parsed[0].claude_usage.as_ref().unwrap().groups[0].buckets;
        assert_eq!(
            (buckets[0].remaining_percent, buckets[1].remaining_percent),
            (88, 1)
        );
        assert!(parse_list(&publish("{}"))[0].claude_usage.is_none());
        let unexpected =
            publish(r#"{"rate_limits":{"five_hour":{"used_percentage":12,"extra":"private"}}}"#);
        assert!(!unexpected.contains("private"));
        assert!(parse_list(&unexpected)[0].claude_usage.is_none());
        std::fs::create_dir(server.path.join(".claude")).unwrap();
        std::fs::write(
            server.path.join(".claude/settings.json"),
            r#"{"statusLine":{"command":"custom"}}"#,
        )
        .unwrap();
        assert_eq!(capture(), "--continue\n");
        profile.args.push("--settings=custom.json".into());
        assert!(!launch(&profile).argv[3].contains("lc_can_capture"));
    }

    #[test]
    fn an_agent_session_with_the_real_tmux() {
        let Some(tmux) = installed_tmux() else {
            eprintln!("tmux is not installed: skipped");
            return;
        };
        let server = TmuxDir::new(&tmux, "agent");
        let dir = server.path.clone();
        let folder = dir.join("work");
        std::fs::create_dir_all(&folder).unwrap();
        let folder = folder.to_str().unwrap().to_string();

        // An "agent" that reports what it got, prints a link and exits with 3,
        // launched as a profile is.
        let agent = format!(
            "printf '%s|%s|%s\\n' \"$LANG\" \"$PWD\" \"$1\" > {dir}/report; \
             echo 'sign in at https://example.com/login?code=1'; exit 3",
            dir = dir.display()
        );
        let profile = crate::agents::Profile {
            id: 7,
            builtin: None,
            name: "test".into(),
            program: "/bin/sh".into(),
            args: vec!["-c".into(), agent, "zero".into(), "ends;".into()],
            folder: folder.clone(),
            env: Default::default(),
            keep_awake: true,
            login_hint: String::new(),
            remote_hint: String::new(),
            created_at: 0,
            updated_at: 0,
        };
        let capabilities = crate::detect::Capabilities {
            shell: Some("/bin/sh".into()),
            locale: Some("C.UTF-8".into()),
            ..Default::default()
        };
        let launch = crate::agents::launch(&profile, "box", "agent", &capabilities).unwrap();
        let new = NewSession {
            env: &launch.env,
            agent: Some((7, &launch)),
            session_id: None,
        };
        let script = new_session_script(&tmux, "agent", &folder, &new).unwrap();
        assert_eq!(run_script(&script, &dir).0, Some(0));
        let (code, stderr) = run_script(&script, &dir);
        assert!(
            code != Some(0) && stderr.contains("duplicate session"),
            "{stderr}"
        );

        let listed = || {
            let (_, stdout, _) = run(&list_command(&tmux).unwrap(), &dir);
            parse_list(&stdout).into_iter().find(|s| s.name == "agent")
        };
        // tmux marks the pane dead when its terminal closes, and knows the
        // status a moment later, once it has reaped the child.
        assert!(
            wait_for(|| listed().is_some_and(|s| !s.running && s.exit_status.is_some())),
            "the agent exits: {:?}",
            listed()
        );
        let session = listed().unwrap();
        assert_eq!(session.exit_status, Some(3));
        assert_eq!(session.profile, Some(7));
        assert_eq!(session.keep_awake, Some("no"));
        let report = std::fs::read_to_string(dir.join("report")).unwrap();
        assert_eq!(report.trim(), format!("C.UTF-8|{folder}|ends;"));

        let (ok, stdout, _) = run(&capture_command(&tmux, "agent").unwrap(), &dir);
        assert!(ok);
        let (width, captured) = stdout.split_once('\n').unwrap();
        assert!(width.parse::<usize>().unwrap() > 0);
        assert_eq!(
            find_links(captured, 80),
            ["https://example.com/login?code=1"]
        );

        // Restarting runs it again: the report is written anew.
        std::fs::remove_file(dir.join("report")).unwrap();
        assert!(run(&respawn_command(&tmux, "agent").unwrap(), &dir).0);
        assert!(wait_for(|| dir.join("report").exists()), "restarted");

        // A running program is not restarted.
        let long = Launch {
            env: vec![],
            argv: vec!["/bin/sh".into(), "-c".into(), "sleep 30".into()],
            awake: Awake::Full,
            remote_control: None,
        };
        let new = NewSession {
            env: &[],
            agent: Some((8, &long)),
            session_id: None,
        };
        let script = new_session_script(&tmux, "long", &folder, &new).unwrap();
        assert_eq!(run_script(&script, &dir).0, Some(0));
        let (ok, _, stderr) = run(&respawn_command(&tmux, "long").unwrap(), &dir);
        assert!(!ok && stderr.contains("still active"), "{stderr}");

        // A shell session starts in the folder; a missing folder is refused.
        let shell = new_session_script(&tmux, "shell", &folder, &NewSession::default()).unwrap();
        assert_eq!(run_script(&shell, &dir).0, Some(0));
        let missing =
            new_session_script(&tmux, "nope", "/no/such/folder", &NewSession::default()).unwrap();
        let (code, stderr) = run_script(&missing, &dir);
        assert_eq!(code, Some(3));
        assert!(stderr.contains("is not a folder"), "{stderr}");
        let names: Vec<String> = {
            let (_, stdout, _) = run(&list_command(&tmux).unwrap(), &dir);
            parse_list(&stdout).into_iter().map(|s| s.name).collect()
        };
        assert_eq!(names, ["agent", "long", "shell"]);
    }

    #[test]
    fn history_with_the_real_tmux() {
        let Some(tmux) = installed_tmux() else {
            eprintln!("tmux is not installed: skipped");
            return;
        };
        let server = TmuxDir::new(&tmux, "history");
        let dir = server.path.clone();
        let read = |query: &HistoryQuery| {
            let script = history_script(&tmux, "work", query).unwrap();
            let output = script_output(&script, &dir);
            let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
            assert!(output.status.success(), "{stderr}");
            let mut read = parse_history(&String::from_utf8_lossy(&output.stdout)).unwrap();
            // With -N tmux fills some rows with spaces.
            for row in read.rows.iter_mut().chain(&mut read.checked) {
                row.truncate(row.trim_end().len());
            }
            read
        };
        let query = |from: Option<u32>, count: u32| HistoryQuery {
            id: 1,
            pane: None,
            col: 0,
            row: 0,
            from,
            count,
            check: 0,
            checks: 0,
            peek: false,
        };
        let launch = Launch {
            env: vec![],
            argv: vec![
                "/bin/sh".into(),
                "-c".into(),
                "printf '\\033[31mred\\033[0m\\n'; seq 2 5000; read x; seq 5001 13000; read x; \
                 printf '\\033[?1049hfull'; sleep 60"
                    .into(),
            ],
            awake: Awake::No,
            remote_control: None,
        };
        let new = NewSession {
            env: &["LANG=C.UTF-8".to_string()],
            agent: Some((1, &launch)),
            session_id: None,
        };
        let script = new_session_script(&tmux, "work", "/tmp", &new).unwrap();
        assert_eq!(run_script(&script, &dir), (Some(0), String::new()));
        let peek = HistoryQuery {
            peek: true,
            ..query(None, 1)
        };
        assert!(wait_for(|| read(&peek).size > 4900));

        // The limit holds for the session's first pane, and nothing is lost.
        let last = read(&query(None, 40));
        assert_eq!((last.limit, last.rows.len()), (10000, 40));
        assert_eq!((last.width, last.height, last.top), (80, 24, 0));
        assert!(last.tmux_mouse && !last.program_mouse && !last.alternate && !last.mode);
        assert_eq!(last.from, last.size + 24 - 40);
        assert_eq!(last.rows[38], "5000");
        assert_eq!(last.rows[39], "");
        let first = read(&query(Some(0), 3));
        assert_eq!((first.from, first.rows.len()), (0, 3));
        assert!(first.rows[0].contains("\u{1b}[31mred"), "{first:?}");
        assert_eq!(first.rows[1..], ["2", "3"]);

        // Known rows come along, from the same moment as the others.
        let checked = read(&HistoryQuery {
            pane: Some(last.pane.clone()),
            check: 100,
            checks: 2,
            ..query(Some(199), 2)
        });
        assert_eq!(checked.checked, ["101", "102"]);
        assert_eq!(checked.rows, ["200", "201"]);

        // A full history drops its oldest tenth at a time: rows move by that.
        let send = |key: &str| {
            let sent = Command::new(&tmux)
                .args(["send-keys", "-t", "=work:", key])
                .env("TMUX_TMPDIR", &dir)
                .status();
            assert!(sent.unwrap().success());
        };
        send("Enter");
        assert!(wait_for(|| read(&query(None, 2)).rows[0] == "13000"));
        let row: u32 = read(&query(Some(0), 1)).rows[0].parse().unwrap();
        assert_eq!((row - 1) % 1000, 0, "{row}");

        // A full-screen program has none.
        send("Enter");
        assert!(wait_for(|| read(&query(None, 5)).alternate));
        assert!(read(&query(None, 5)).rows.is_empty());

        let gone = HistoryQuery {
            pane: Some("%99".into()),
            ..query(None, 5)
        };
        let output = script_output(&history_script(&tmux, "work", &gone).unwrap(), &dir);
        assert!(!output.status.success());
    }

    /// bash 3.2, macOS's /bin/sh, ends a `$(…)` at the `)` of a `case` pattern.
    #[test]
    fn scripts_have_no_case_inside_a_substitution() {
        for script in [NEW_SESSION, RELAUNCH_SESSION, HISTORY] {
            let code: String = script
                .lines()
                .filter(|line| !line.trim_start().starts_with('#'))
                .flat_map(|line| [line, "\n"])
                .collect();
            for (at, _) in code.match_indices("$(") {
                let rest = &code[at + 2..];
                let mut depth = 1;
                let end = rest.find(|c| {
                    depth += (c == '(') as i32 - (c == ')') as i32;
                    depth == 0
                });
                let inside = &rest[..end.expect("it closes")];
                assert!(!inside.contains("case "), "{inside}");
            }
        }
    }

    #[test]
    fn history_queries_are_checked() {
        let parse = |text: &str| {
            serde_json::from_str::<HistoryQuery>(text).is_ok_and(|query| query.is_valid())
        };
        assert!(parse(r#"{"id":1,"count":100,"col":3,"row":2}"#));
        assert!(parse(
            r#"{"id":1,"count":1000,"pane":"%12","from":0,"check":5,"checks":20}"#
        ));
        for bad in [
            r#"{"id":1,"count":0}"#,
            r#"{"id":1,"count":1001}"#,
            r#"{"id":1,"count":1,"checks":51}"#,
            r#"{"id":1,"count":1,"from":-1}"#,
            r#"{"id":1,"count":1,"from":4000000000}"#,
            r#"{"id":1,"count":1,"pane":"work"}"#,
            r#"{"id":1,"count":1,"pane":"%"}"#,
            r#"{"id":1,"count":1,"pane":"%1;ls"}"#,
            r#"{"id":1,"count":1,"other":1}"#,
        ] {
            assert!(!parse(bad), "{bad}");
        }
        assert_eq!(parse_history("%1|0|0"), None);
        assert_eq!(parse_history("%1|0|0|80|24|0|0|0|1|2000|0|1|0\nx\n"), None);
    }

    #[test]
    fn the_commands_work_with_the_real_tmux() {
        let Some(tmux) = installed_tmux() else {
            eprintln!("tmux is not installed: skipped");
            return;
        };
        let server = TmuxDir::new(&tmux, "tmux");
        let dir = server.path.clone();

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
    }
}
