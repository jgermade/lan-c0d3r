//! What a machine has: OS, architecture, tools and how to put it to sleep.
//!
//! A fixed script runs on the machine over SSH and prints `name=value`
//! lines; it changes nothing. Non-interactive SSH sessions get a short
//! `PATH` (without Homebrew, on macOS and on Linux), so the script looks in
//! the usual places and in the user's login shell `PATH`, and reports the absolute
//! path of each tool: later commands run those paths, not names.

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::db::{Db, DbError, unix_now};
use crate::net::MacAddress;

/// The detection script, run with `/bin/sh -s`. It avoids variable names
/// that zsh reserves (`path`, `status`), in case `/bin/sh` is zsh.
pub const SCRIPT: &str = r#"
PATH="/opt/homebrew/bin:/opt/homebrew/sbin:/usr/local/bin:/home/linuxbrew/.linuxbrew/bin:/home/linuxbrew/.linuxbrew/sbin:$HOME/.linuxbrew/bin:$HOME/.local/bin:$HOME/.opencode/bin:$HOME/bin:/usr/bin:/bin:/usr/sbin:/sbin:${PATH:-}"
export PATH

# name=value, the value on one line, printable, at most 200 characters.
# Only this function writes to standard output: a tool's own output never
# reaches it raw, so a tool cannot pass off a line of its own.
say() {
  printf '%s=%s\n' "$1" "$(printf '%s' "$2" | tr -d '\000-\037\177' | cut -c 1-200)"
}

# Runs a command with no input for at most 10 seconds and prints its standard
# output. The output goes through a file, so that a child the command leaves
# behind cannot hold the script up.
limited() {
  out=$(mktemp "${TMPDIR:-/tmp}/lan-c0d3r.XXXXXX") || return 1
  "$@" </dev/null >"$out" 2>/dev/null &
  pid=$!
  (
    trap 'kill "$nap" 2>/dev/null; exit 0' TERM
    sleep 10 &
    nap=$!
    wait "$nap"
    kill "$pid"
  ) </dev/null >/dev/null 2>&1 &
  dog=$!
  wait "$pid"
  code=$?
  kill "$dog" 2>/dev/null
  cat "$out"
  rm -f "$out"
  return "$code"
}

found() {
  location=$(command -v "$1" 2>/dev/null) || return 1
  case "$location" in
    /*) printf '%s' "$location" ;;
    *) return 1 ;;
  esac
}

os=$(uname -s)
say os "$os"
say arch "$(uname -m)"
say kernel "$(uname -r)"
say hostname "$(uname -n)"
say user "$(id -un)"
say groups "$(id -Gn)"
say shell "${SHELL:-}"
case "$os" in
  Darwin)
    say os_name "$(sw_vers -productName 2>/dev/null)"
    say os_version "$(sw_vers -productVersion 2>/dev/null)"
    say console_user "$(stat -f %Su /dev/console 2>/dev/null)"
    ;;
  Linux)
    if [ -r /etc/os-release ]; then
      say os_name "$(sed -n 's/^NAME=//p' /etc/os-release | tr -d '"')"
      say os_version "$(sed -n 's/^VERSION_ID=//p' /etc/os-release | tr -d '"')"
    fi
    ;;
esac

# The PATH the user's login shell sets up (Homebrew's goes in ~/.zprofile).
case "${SHELL:-}" in
  /*/fish)
    login_path=$(limited "$SHELL" -lc 'printf "\nlan-c0d3r-path=%s\n" (string join : -- $PATH)' | sed -n 's/^lan-c0d3r-path=//p' | tail -n 1)
    ;;
  /*/bash|/*/zsh|/*/sh|/*/dash|/*/ksh|/*/mksh|/*/ash)
    login_path=$(limited "$SHELL" -lc 'printf "\nlan-c0d3r-path=%s\n" "$PATH"' | sed -n 's/^lan-c0d3r-path=//p' | tail -n 1)
    ;;
  *) login_path= ;;
esac
if [ -n "$login_path" ]; then
  PATH="$login_path:$PATH"
fi

tool() {
  name=$1
  shift
  location=$(found "$name") || return 0
  say "tool.$name.path" "$location"
  say "tool.$name.version" "$(limited "$location" "$@" | head -n 1)"
}
tool tmux -V
tool colima version
tool kiri --version
tool docker --version
tool claude --version
tool agy --version
tool codex --version
tool opencode --version
tool copilot --version
tool brew --version

if colima=$(found colima); then
  if limited "$colima" status >/dev/null; then
    say colima.running yes
  else
    say colima.running no
  fi
fi
if docker=$(found docker); then
  say docker.context "$(limited "$docker" context show | head -n 1)"
  say docker.contexts "$(limited "$docker" context ls --format '{{.Name}}' | tr '\n' ' ')"
fi

# A UTF-8 locale for sessions: tmux's server starts from a non-interactive
# SSH session, which usually has no LANG.
if locales=$(limited locale -a); then
  utf8=""
  for wanted in C.UTF-8 C.utf8 en_US.UTF-8 en_US.utf8; do
    if printf '%s\n' "$locales" | grep -qx "$wanted"; then
      utf8=$wanted
      break
    fi
  done
  if [ -z "$utf8" ]; then
    utf8=$(printf '%s\n' "$locales" | grep -i -m 1 -E '^[A-Za-z0-9_.@-]+\.utf-?8$')
  fi
  if [ -n "$utf8" ]; then
    say locale "$utf8"
  fi
fi

# What keeps the machine awake while an agent runs. On Linux, polkit may
# refuse the sleep lock to an SSH session and allow only the idle one.
case "$os" in
  Darwin)
    if caffeinate=$(found caffeinate); then
      say awake.caffeinate "$caffeinate"
    fi
    ;;
  Linux)
    if inhibit=$(found systemd-inhibit); then
      for what in sleep:idle idle; do
        if limited "$inhibit" --what="$what" --who=lan-c0d3r --why=detection --mode=block true; then
          say awake.inhibit "$inhibit"
          say awake.what "$what"
          break
        fi
      done
    fi
    ;;
esac

case "$os" in
  Darwin)
    if pmset=$(found pmset); then
      say sleep.pmset "$pmset"
    fi
    ;;
  Linux)
    if systemctl=$(found systemctl) && sudo=$(found sudo) \
      && limited "$sudo" -n -l "$systemctl" suspend >/dev/null; then
      say sleep.sudo "$sudo"
      say sleep.systemctl "$systemctl"
    fi
    ;;
esac

# MAC address of the interface serving the SSH connection (or the default route).
iface=""
client_ip=""
server_ip=""
if [ -n "${SSH_CONNECTION:-}" ]; then
  client_ip=$(printf '%s' "$SSH_CONNECTION" | awk '{print $1}')
  server_ip=$(printf '%s' "$SSH_CONNECTION" | awk '{print $3}')
  case "$server_ip" in
    127.*|::1) client_ip="" ;;
  esac
fi
case "$os" in
  Darwin)
    if [ -n "$client_ip" ]; then
      iface=$(route -n get "$client_ip" 2>/dev/null | sed -n 's/^[[:space:]]*interface: //p' | head -n 1)
    fi
    if [ -z "$iface" ] || [ "$iface" = "lo0" ]; then
      iface=$(route -n get default 2>/dev/null | sed -n 's/^[[:space:]]*interface: //p' | head -n 1)
    fi
    if [ -n "$iface" ] && [ "$iface" != "lo0" ]; then
      say mac "$(ifconfig "$iface" 2>/dev/null | awk '/^[[:space:]]*ether /{print $2; exit}')"
    fi
    ;;
  Linux)
    if ip_cmd=$(found ip); then
      if [ -n "$client_ip" ]; then
        iface=$("$ip_cmd" -o route get "$client_ip" 2>/dev/null | sed -n 's/.* dev \([^ ]*\).*/\1/p' | head -n 1)
      fi
      if [ -z "$iface" ] || [ "$iface" = "lo" ]; then
        iface=$("$ip_cmd" -o route show default 2>/dev/null | sed -n 's/.* dev \([^ ]*\).*/\1/p' | head -n 1)
      fi
    fi
    if [ -n "$iface" ] && [ "$iface" != "lo" ] && [ -r "/sys/class/net/$iface/address" ]; then
      say mac "$(cat "/sys/class/net/$iface/address")"
    fi
    ;;
esac

# Remote desktop (VNC / RDP) listeners (passive, no root required).
screen_info=""
screen_checked=""
case "$os" in
  Darwin)
    if ns_cmd=$(found netstat); then
      screen_checked=yes
      screen_info=$(limited "$ns_cmd" -an -p tcp | awk '
        $6 == "LISTEN" {
          a = $4
          if (a == "127.0.0.1.5900" || a == "*.5900") {
            if ($1 == "tcp4" || $1 == "tcp46") v4 = 1
            if ($1 == "tcp6" || $1 == "tcp46") v6 = 1
          } else if (a == "::1.5900") {
            v6 = 1
          }
          if (a ~ /\.3389$/) rdp = 1
          if (a ~ /\.590[1-9]$/) other[substr(a, length(a) - 3)] = 1
        }
        END {
          if (v4) print "vnc_5900"
          if (v6) print "vnc_5900_ipv6"
          if (rdp) print "rdp_3389"
          for (p in other) print "port:" p
        }
      ')
    fi
    ;;
  Linux)
    if ss_cmd=$(found ss); then
      screen_checked=yes
      v6only=$(cat /proc/sys/net/ipv6/bindv6only 2>/dev/null || printf 0)
      screen_info=$(limited "$ss_cmd" -tln | awk -v v6only="$v6only" '
        $1 == "LISTEN" {
          a = $4
          if (a == "127.0.0.1:5900" || a == "0.0.0.0:5900" || a == "*:5900") v4 = 1
          else if (a == "[::1]:5900") v6 = 1
          else if (a == "[::]:5900") {
            v6 = 1
            if (v6only != "1") v4 = 1
          }
          if (a ~ /:3389$/) rdp = 1
          if (a ~ /:590[1-9]$/) other[substr(a, length(a) - 3)] = 1
        }
        END {
          if (v4) print "vnc_5900"
          if (v6) print "vnc_5900_ipv6"
          if (rdp) print "rdp_3389"
          for (p in other) print "port:" p
        }
      ')
    fi
    if lc_cmd=$(found loginctl); then
      st=$("$lc_cmd" list-sessions --no-legend 2>/dev/null | head -n 8 | while read -r sid _; do
        [ -n "$sid" ] || continue
        t=$("$lc_cmd" show-session "$sid" -p Type --value 2>/dev/null)
        if [ "$t" = "wayland" ] || [ "$t" = "x11" ]; then
          printf '%s\n' "$t"
          break
        fi
      done)
      if [ -n "$st" ]; then
        say screen.session_type "$st"
      fi
    fi
    ;;
esac
if [ "$screen_checked" = "yes" ]; then
  say screen.checked yes
  other_ports=""
  for item in $screen_info; do
    case "$item" in
      vnc_5900) say screen.vnc_5900 yes ;;
      vnc_5900_ipv6) say screen.vnc_5900_ipv6 yes ;;
      rdp_3389) say screen.rdp_3389 yes ;;
      port:*) other_ports="${other_ports:+$other_ports }${item#port:}" ;;
    esac
  done
  if [ -n "$other_ports" ]; then
    say screen.vnc_other_ports "$other_ports"
  fi
fi
say done yes
"#;

/// A tool found on the machine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tool {
    /// Absolute path.
    pub path: String,
    /// The first line of its version output.
    pub version: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tools {
    pub tmux: Option<Tool>,
    pub colima: Option<Tool>,
    pub kiri: Option<Tool>,
    pub docker: Option<Tool>,
    pub claude: Option<Tool>,
    pub agy: Option<Tool>,
    pub codex: Option<Tool>,
    pub opencode: Option<Tool>,
    pub copilot: Option<Tool>,
    pub brew: Option<Tool>,
}

/// What keeps the machine awake while an agent runs: the agent runs under it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum KeepAwake {
    /// macOS: `caffeinate -s`, no system sleep (on AC power, as a Mac mini is).
    Caffeinate { caffeinate: String },
    /// Linux: `systemd-inhibit --mode=block`, holding `what`.
    SystemdInhibit { inhibit: String, what: InhibitWhat },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InhibitWhat {
    /// Neither sleep nor idle sleep: the machine stays up.
    SleepAndIdle,
    /// Only idle sleep (what polkit allows an SSH session by default):
    /// a suspend asked for by hand or by the desktop still happens.
    Idle,
}

impl InhibitWhat {
    pub fn as_arg(self) -> &'static str {
        match self {
            InhibitWhat::SleepAndIdle => "--what=sleep:idle",
            InhibitWhat::Idle => "--what=idle",
        }
    }
}

/// How lan-c0d3r can put the machine to sleep.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum SleepCommand {
    /// macOS: `pmset sleepnow`.
    Pmset { pmset: String },
    /// Linux: `sudo -n systemctl suspend`, which sudoers allows without a
    /// password.
    SudoSystemctl { sudo: String, systemctl: String },
}

/// Remote desktop (VNC / RDP) TCP listeners observed on the machine.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScreenInfo {
    /// Whether something is listening on IPv4 loopback `127.0.0.1:5900` (or `0.0.0.0:5900` / `*:5900`).
    pub vnc_5900: bool,
    /// Whether something is listening on IPv6 `[::1]:5900` (or `[::]:5900`).
    pub vnc_5900_ipv6: bool,
    /// Other listening VNC ports (`5901..=5909`), sorted ascending.
    pub vnc_other_ports: Vec<u16>,
    /// Whether something is listening on port `3389` (RDP).
    pub rdp_3389: bool,
    /// Linux graphical session type if detected (`wayland` or `x11`).
    pub session_type: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Capabilities {
    /// `macos`, `linux`, or `uname -s` in lower case.
    pub os: String,
    pub windows_helper: bool,
    pub windows_managed_helper: bool,
    pub windows_opencode_helper: bool,
    pub windows_copilot_helper: bool,
    pub os_name: Option<String>,
    pub os_version: Option<String>,
    pub kernel: Option<String>,
    /// `uname -m`: `arm64` on Apple silicon, `x86_64` on an N100.
    pub arch: String,
    pub hostname: Option<String>,
    pub user: Option<String>,
    /// In `admin` (macOS), `sudo` or `wheel` (Linux).
    pub admin: bool,
    pub shell: Option<String>,
    /// macOS: who is logged in at the screen; `root` at the login window,
    /// as after a reboot.
    pub console_user: Option<String>,
    pub tools: Tools,
    pub colima_running: Option<bool>,
    pub docker_context: Option<String>,
    pub docker_contexts: Vec<String>,
    pub sleep: Option<SleepCommand>,
    /// A UTF-8 locale the machine has, such as `C.UTF-8`: sessions get it as
    /// `LANG`.
    pub locale: Option<String>,
    pub keep_awake: Option<KeepAwake>,
    /// Unicast MAC address of the interface serving SSH or the default route.
    pub mac: Option<String>,
    /// Remote desktop listeners found during detection; `None` if not checked.
    pub screen: Option<ScreenInfo>,
}

/// The script's output did not look like a finished run.
#[derive(Debug, PartialEq, Eq)]
pub struct ParseError(pub String);

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "unexpected detection output: {}", self.0)
    }
}

fn is_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 40
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'.')
}

fn text(value: &str) -> Option<String> {
    let value: String = value
        .chars()
        .filter(|c| !c.is_control())
        .take(200)
        .collect();
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_string())
}

fn path(value: &str) -> Option<String> {
    text(value).filter(|value| value.starts_with('/'))
}

/// A locale name as `locale -a` lists them, safe in an environment value.
pub fn is_locale(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 40
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'@' | b'-'))
}

fn parse_screen(values: &std::collections::HashMap<&str, &str>) -> Option<ScreenInfo> {
    if values.get("screen.checked") != Some(&"yes") {
        return None;
    }
    let mut vnc_other_ports: Vec<u16> = values
        .get("screen.vnc_other_ports")
        .copied()
        .unwrap_or_default()
        .split_whitespace()
        .filter_map(|token| token.parse::<u16>().ok())
        .filter(|port| (5901..=5909).contains(port))
        .collect();
    vnc_other_ports.sort_unstable();
    vnc_other_ports.dedup();
    let session_type = values
        .get("screen.session_type")
        .and_then(|value| text(value))
        .filter(|value| matches!(value.as_str(), "wayland" | "x11"));
    Some(ScreenInfo {
        vnc_5900: values.get("screen.vnc_5900") == Some(&"yes"),
        vnc_5900_ipv6: values.get("screen.vnc_5900_ipv6") == Some(&"yes"),
        vnc_other_ports,
        rdp_3389: values.get("screen.rdp_3389") == Some(&"yes"),
        session_type,
    })
}

/// Reads the script's output. Unknown names are ignored, so that a newer
/// script can report more.
pub fn parse(output: &str) -> Result<Capabilities, ParseError> {
    let mut values = std::collections::HashMap::new();
    for line in output.lines() {
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        if is_name(name) {
            values.entry(name).or_insert(value);
        }
    }
    if values.get("done") != Some(&"yes") {
        return Err(ParseError("the script did not finish".into()));
    }
    let get = |name: &str| values.get(name).and_then(|value| text(value));
    let get_path = |name: &str| values.get(name).and_then(|value| path(value));

    let os = match get("os") {
        Some(os) if os == "Darwin" => "macos".to_string(),
        Some(os) => os.to_lowercase(),
        None => return Err(ParseError("no operating system".into())),
    };
    let arch = get("arch").ok_or_else(|| ParseError("no architecture".into()))?;
    let user = get("user");
    let groups = get("groups").unwrap_or_default();
    let admin = user.as_deref() == Some("root")
        || groups
            .split_whitespace()
            .any(|group| matches!(group, "admin" | "sudo" | "wheel"));
    let windows = os == "windows";
    let tool = |name: &str| {
        if windows {
            return (matches!(name, "agy" | "codex" | "claude" | "opencode" | "copilot")
                && get(&format!("win.{name}")).as_deref() == Some("yes"))
            .then(|| Tool {
                path: name.to_owned(),
                version: None,
            });
        }
        get_path(&format!("tool.{name}.path")).map(|path| Tool {
            path,
            version: get(&format!("tool.{name}.version")),
        })
    };
    let sleep = match (
        get_path("sleep.pmset"),
        get_path("sleep.sudo"),
        get_path("sleep.systemctl"),
    ) {
        (Some(pmset), _, _) => Some(SleepCommand::Pmset { pmset }),
        (None, Some(sudo), Some(systemctl)) => {
            Some(SleepCommand::SudoSystemctl { sudo, systemctl })
        }
        _ => None,
    };
    let keep_awake = match (
        get_path("awake.caffeinate"),
        get_path("awake.inhibit"),
        get("awake.what").as_deref(),
    ) {
        (Some(caffeinate), _, _) => Some(KeepAwake::Caffeinate { caffeinate }),
        (None, Some(inhibit), Some("sleep:idle")) => Some(KeepAwake::SystemdInhibit {
            inhibit,
            what: InhibitWhat::SleepAndIdle,
        }),
        (None, Some(inhibit), Some("idle")) => Some(KeepAwake::SystemdInhibit {
            inhibit,
            what: InhibitWhat::Idle,
        }),
        _ => None,
    };

    Ok(Capabilities {
        windows_helper: windows && get("win.helper").as_deref() == Some("yes"),
        windows_managed_helper: windows && get("win.managed_helper").as_deref() == Some("yes"),
        windows_opencode_helper: windows && get("win.opencode_helper").as_deref() == Some("yes"),
        windows_copilot_helper: windows && get("win.copilot_helper").as_deref() == Some("yes"),
        os,
        os_name: get("os_name"),
        os_version: get("os_version"),
        kernel: get("kernel"),
        arch,
        hostname: get("hostname"),
        user,
        admin,
        shell: get_path("shell"),
        console_user: get("console_user"),
        tools: Tools {
            tmux: tool("tmux"),
            colima: tool("colima"),
            kiri: tool("kiri"),
            docker: tool("docker"),
            claude: tool("claude"),
            agy: tool("agy"),
            codex: tool("codex"),
            opencode: tool("opencode"),
            copilot: tool("copilot"),
            brew: tool("brew"),
        },
        colima_running: get("colima.running").map(|value| value == "yes"),
        docker_context: get("docker.context"),
        docker_contexts: get("docker.contexts")
            .unwrap_or_default()
            .split_whitespace()
            .map(str::to_string)
            .collect(),
        sleep,
        locale: get("locale").filter(|locale| is_locale(locale)),
        keep_awake,
        mac: get("mac")
            .and_then(|value| value.parse::<MacAddress>().ok())
            .map(|mac| mac.to_string()),
        screen: parse_screen(&values),
    })
}

/// Stored capabilities, with when they were detected.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Detected {
    pub detected_at: i64,
    #[serde(flatten)]
    pub capabilities: Capabilities,
}

impl Db {
    pub async fn store_capabilities(
        &self,
        machine_id: i64,
        capabilities: &Capabilities,
    ) -> Result<(), DbError> {
        let data = serde_json::to_string(capabilities)
            .map_err(|error| DbError::Corrupt(format!("encoding capabilities: {error}")))?;
        self.call(move |connection| {
            connection.execute(
                "INSERT INTO capabilities (machine_id, detected_at, data) VALUES (?1, ?2, ?3) \
                 ON CONFLICT (machine_id) DO UPDATE SET detected_at = ?2, data = ?3",
                params![machine_id, unix_now(), data],
            )?;
            Ok(())
        })
        .await
    }

    /// The machine's last detected capabilities. Data this version cannot
    /// read counts as none: detecting again replaces it.
    pub async fn capabilities(&self, machine_id: i64) -> Result<Option<Detected>, DbError> {
        let row: Option<(i64, String)> = self
            .call(move |connection| {
                Ok::<_, DbError>(
                    connection
                        .query_row(
                            "SELECT detected_at, data FROM capabilities WHERE machine_id = ?1",
                            [machine_id],
                            |row| Ok((row.get(0)?, row.get(1)?)),
                        )
                        .optional()?,
                )
            })
            .await?;
        Ok(
            row.and_then(|(detected_at, data)| match serde_json::from_str(&data) {
                Ok(capabilities) => Some(Detected {
                    detected_at,
                    capabilities,
                }),
                Err(error) => {
                    tracing::warn!(machine_id, %error, "stored capabilities are unreadable");
                    None
                }
            }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAC: &str = "os=Darwin
arch=arm64
kernel=25.0.0
hostname=mini.local
user=coder
groups=staff everyone admin
shell=/bin/zsh
os_name=macOS
os_version=26.1
console_user=root
tool.tmux.path=/opt/homebrew/bin/tmux
tool.tmux.version=tmux 3.5a
tool.colima.path=/opt/homebrew/bin/colima
tool.colima.version=colima version 0.9.1
tool.docker.path=/opt/homebrew/bin/docker
tool.docker.version=Docker version 28.3.0, build 38b7060
tool.claude.path=/Users/coder/.local/bin/claude
tool.claude.version=2.0.31 (Claude Code)
tool.codex.path=/Users/coder/.local/bin/codex
tool.codex.version=codex-cli 0.80.0
tool.opencode.path=/Users/coder/.opencode/bin/opencode
tool.opencode.version=2.0.0
tool.copilot.path=/opt/homebrew/bin/copilot
tool.copilot.version=GitHub Copilot CLI 1.0.0
colima.running=no
docker.context=colima
docker.contexts=colima default
sleep.pmset=/usr/bin/pmset
locale=en_US.UTF-8
awake.caffeinate=/usr/bin/caffeinate
done=yes
";

    #[test]
    fn a_mac_is_read() {
        let capabilities = parse(MAC).unwrap();
        assert_eq!(capabilities.os, "macos");
        assert_eq!(capabilities.arch, "arm64");
        assert_eq!(capabilities.os_version.as_deref(), Some("26.1"));
        assert!(capabilities.admin);
        assert_eq!(capabilities.console_user.as_deref(), Some("root"));
        assert_eq!(
            capabilities.tools.tmux,
            Some(Tool {
                path: "/opt/homebrew/bin/tmux".into(),
                version: Some("tmux 3.5a".into())
            })
        );
        assert_eq!(capabilities.tools.agy, None);
        assert_eq!(
            capabilities.tools.codex,
            Some(Tool {
                path: "/Users/coder/.local/bin/codex".into(),
                version: Some("codex-cli 0.80.0".into())
            })
        );
        assert_eq!(
            capabilities.tools.opencode,
            Some(Tool {
                path: "/Users/coder/.opencode/bin/opencode".into(),
                version: Some("2.0.0".into())
            })
        );
        assert_eq!(
            capabilities.tools.copilot,
            Some(Tool {
                path: "/opt/homebrew/bin/copilot".into(),
                version: Some("GitHub Copilot CLI 1.0.0".into())
            })
        );
        assert_eq!(capabilities.colima_running, Some(false));
        assert_eq!(capabilities.docker_contexts, ["colima", "default"]);
        assert_eq!(
            capabilities.sleep,
            Some(SleepCommand::Pmset {
                pmset: "/usr/bin/pmset".into()
            })
        );
        assert_eq!(capabilities.locale.as_deref(), Some("en_US.UTF-8"));
        assert_eq!(
            capabilities.keep_awake,
            Some(KeepAwake::Caffeinate {
                caffeinate: "/usr/bin/caffeinate".into()
            })
        );
    }

    #[test]
    fn keep_awake_and_locale_on_linux() {
        let base = "os=Linux\narch=x86_64\n";
        let read = |extra: &str| parse(&format!("{base}{extra}done=yes\n")).unwrap();
        assert_eq!(
            read("awake.inhibit=/usr/bin/systemd-inhibit\nawake.what=sleep:idle\n").keep_awake,
            Some(KeepAwake::SystemdInhibit {
                inhibit: "/usr/bin/systemd-inhibit".into(),
                what: InhibitWhat::SleepAndIdle
            })
        );
        assert_eq!(
            read("awake.inhibit=/usr/bin/systemd-inhibit\nawake.what=idle\n").keep_awake,
            Some(KeepAwake::SystemdInhibit {
                inhibit: "/usr/bin/systemd-inhibit".into(),
                what: InhibitWhat::Idle
            })
        );
        assert_eq!(
            read("awake.inhibit=/usr/bin/systemd-inhibit\n").keep_awake,
            None
        );
        assert_eq!(read("awake.what=idle\n").keep_awake, None);
        assert_eq!(read("locale=C.UTF-8\n").locale.as_deref(), Some("C.UTF-8"));
        assert_eq!(read("locale=C.UTF-8; id\n").locale, None);
        assert_eq!(read("").locale, None);
    }

    #[test]
    fn older_stored_capabilities_still_read() {
        let old = r#"{"os":"linux","arch":"x86_64","tools":{}}"#;
        let capabilities: Capabilities = serde_json::from_str(old).unwrap();
        assert_eq!(capabilities.locale, None);
        assert_eq!(capabilities.keep_awake, None);
    }

    #[test]
    fn unfinished_or_odd_output_is_refused_or_cleaned() {
        assert!(parse("os=Linux\narch=x86_64\n").is_err(), "no done=yes");
        assert!(parse("arch=x86_64\ndone=yes\n").is_err(), "no os");

        let odd = "os=Linux\narch=x86_64\ngroups=users\ntool.tmux.path=tmux\n\
                   tool.docker.path=/usr/bin/docker\ntool.docker.version=\u{1b}[31mDocker\n\
                   Weird-Name=1\nsleep.sudo=/usr/bin/sudo\nos=Darwin\ndone=yes\n";
        let capabilities = parse(odd).unwrap();
        assert_eq!(capabilities.os, "linux", "the first value counts");
        assert!(!capabilities.admin);
        assert_eq!(capabilities.tools.tmux, None, "relative paths are ignored");
        assert_eq!(
            capabilities.tools.docker.unwrap().version.as_deref(),
            Some("[31mDocker"),
            "control characters are dropped"
        );
        assert_eq!(capabilities.sleep, None, "sudo alone is not enough");
    }

    #[test]
    fn mac_is_normalized_and_invalid_values_are_ignored() {
        let with_mac = |value: &str| {
            parse(&format!("os=Linux\narch=x86_64\nmac={value}\ndone=yes\n")).unwrap()
        };
        assert_eq!(
            with_mac("84:47:09:2A:BD:2A").mac.as_deref(),
            Some("84:47:09:2a:bd:2a")
        );
        assert_eq!(
            with_mac("AA-BB-CC-DD-EE-FF").mac.as_deref(),
            Some("aa:bb:cc:dd:ee:ff")
        );
        assert_eq!(with_mac("00:00:00:00:00:00").mac, None);
        assert_eq!(with_mac("ff:ff:ff:ff:ff:ff").mac, None);
        assert_eq!(with_mac("01:00:5e:00:00:01").mac, None);
        assert_eq!(with_mac("not-a-mac").mac, None);
        assert_eq!(with_mac("").mac, None);
    }

    #[test]
    fn screen_info_is_parsed() {
        let base = "os=Linux\narch=x86_64\n";
        let read = |extra: &str| parse(&format!("{base}{extra}done=yes\n")).unwrap().screen;

        assert_eq!(read(""), None);
        assert_eq!(
            read("screen.checked=yes\n"),
            Some(ScreenInfo {
                vnc_5900: false,
                vnc_5900_ipv6: false,
                vnc_other_ports: vec![],
                rdp_3389: false,
                session_type: None,
            })
        );
        assert_eq!(
            read(
                "screen.checked=yes\nscreen.vnc_5900=yes\nscreen.vnc_5900_ipv6=yes\n\
                 screen.rdp_3389=yes\nscreen.vnc_other_ports=5902 5901 5901 22 5999 bad\n\
                 screen.session_type=wayland\n"
            ),
            Some(ScreenInfo {
                vnc_5900: true,
                vnc_5900_ipv6: true,
                vnc_other_ports: vec![5901, 5902],
                rdp_3389: true,
                session_type: Some("wayland".into()),
            })
        );
        assert_eq!(
            read("screen.checked=yes\nscreen.session_type=tty\n")
                .unwrap()
                .session_type,
            None
        );
    }

    #[test]
    fn the_script_runs_here() {
        let output = std::process::Command::new("sh")
            .arg("-c")
            .arg(SCRIPT)
            .output()
            .unwrap();
        let capabilities = parse(&String::from_utf8_lossy(&output.stdout)).unwrap();
        assert_eq!(capabilities.os, std::env::consts::OS);
        assert!(!capabilities.arch.is_empty());
    }

    #[tokio::test]
    async fn capabilities_are_stored() {
        let db = Db::open_in_memory().unwrap();
        let machine = db
            .create_machine(
                crate::machines::MachineInput {
                    name: Some("mini".into()),
                    host: Some("192.168.1.20".into()),
                    ssh_user: Some("coder".into()),
                    ..Default::default()
                }
                .validate()
                .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(db.capabilities(machine.id).await.unwrap(), None);
        let capabilities = parse(MAC).unwrap();
        db.store_capabilities(machine.id, &capabilities)
            .await
            .unwrap();
        db.store_capabilities(machine.id, &capabilities)
            .await
            .unwrap();
        assert_eq!(
            db.capabilities(machine.id)
                .await
                .unwrap()
                .unwrap()
                .capabilities,
            capabilities
        );
    }
}
