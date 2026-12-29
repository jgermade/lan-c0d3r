//! Commands for a machine's shell (STACK.md, security invariant 11).
//!
//! SSH sends a command as one string, which the remote login shell (zsh on
//! macOS, Bash or Fish on Linux) parses. So every command is built here:
//! programs and scripts come from this crate's code (`&'static str`), and
//! every value is single-quoted, which both shells read literally. Nothing
//! else may put text into a command.

use std::fmt;

/// A value that cannot be passed to a remote shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuoteError(pub &'static str);

impl fmt::Display for QuoteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for QuoteError {}

/// Quotes one word for POSIX shells and Fish. Close the single-quoted
/// segment and escape both apostrophes and backslashes outside it.
/// Control characters are refused.
pub fn quote(value: &str) -> Result<String, QuoteError> {
    if value.chars().any(char::is_control) {
        return Err(QuoteError(
            "control characters cannot be sent to a remote shell",
        ));
    }
    let mut word = String::from("'");
    for ch in value.chars() {
        match ch {
            '\\' | '\'' => {
                word.push('\'');
                word.push('\\');
                word.push(ch);
                word.push('\'');
            }
            _ => word.push(ch),
        }
    }
    word.push('\'');
    Ok(word)
}

/// A command line for the remote shell.
#[derive(Clone, PartialEq, Eq)]
pub struct RemoteCommand(String);

impl RemoteCommand {
    /// Starts a command with a program named in this crate's code: a path or
    /// name of `[A-Za-z0-9_./-]`, which the shell takes as it is.
    pub fn program(program: &'static str) -> Self {
        assert!(
            !program.is_empty()
                && program
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'/' | b'-')),
            "not a plain program name: {program}"
        );
        RemoteCommand(program.to_string())
    }

    /// A program found on the machine (such as `/opt/homebrew/bin/colima`
    /// from detection): quoted, since it is data from the machine.
    pub fn found_program(path: &str) -> Result<Self, QuoteError> {
        if !path.starts_with('/') {
            return Err(QuoteError(
                "a program found on the machine must be an absolute path",
            ));
        }
        Ok(RemoteCommand(quote(path)?))
    }

    /// An option or keyword written in this crate's code, such as `-s` or
    /// `suspend`.
    pub fn flag(mut self, flag: &'static str) -> Self {
        assert!(
            !flag.is_empty()
                && flag
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'=')),
            "not a plain flag: {flag}"
        );
        self.0.push(' ');
        self.0.push_str(flag);
        self
    }

    /// Any value, quoted.
    pub fn arg(mut self, value: &str) -> Result<Self, QuoteError> {
        self.0.push(' ');
        self.0.push_str(&quote(value)?);
        Ok(self)
    }

    /// Execute a fixed Windows PowerShell script without shell quoting or
    /// embedding any untrusted arguments. The script may read raw stdin.
    pub(crate) fn windows_powershell(script: &'static str) -> Self {
        let bytes: Vec<_> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
        Self(format!(
            "powershell.exe -NoLogo -NoProfile -NonInteractive -EncodedCommand {}",
            base64(&bytes)
        ))
    }

    /// Stock Windows OpenSSH cmd.exe. The location is fixed and only the
    /// allow-listed runner is interpolated. No PATH or PowerShell pipe rewrite.
    pub(crate) fn windows_managed_helper(runner: &'static str) -> Self {
        assert!(matches!(
            runner,
            "shell" | "agy" | "claude" | "codex" | "opencode" | "copilot"
        ));
        Self(format!(
            r#"if exist "%LOCALAPPDATA%\lan-c0d3r\bin\lan-c0d3r-session.exe" ("%LOCALAPPDATA%\lan-c0d3r\bin\lan-c0d3r-session.exe" attach {runner}) else (exit /b 1)"#
        ))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

// RFC 4648, for Windows PowerShell's UTF-16LE -EncodedCommand only.
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let a = chunk[0] as usize;
        let b = chunk.get(1).copied().unwrap_or(0) as usize;
        let c = chunk.get(2).copied().unwrap_or(0) as usize;
        out.push(ALPHABET[a >> 2] as char);
        out.push(ALPHABET[(a & 3) << 4 | b >> 4] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[(b & 15) << 2 | c >> 6] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[c & 63] as char
        } else {
            '='
        });
    }
    out
}

impl fmt::Debug for RemoteCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RemoteCommand({})", self.0)
    }
}

impl fmt::Display for RemoteCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A fixed `sh` script run with `/bin/sh -s -- ARGS…`: the script travels on
/// standard input, so only its arguments are on the command line, quoted.
#[derive(Debug, Clone)]
pub struct Script {
    pub command: RemoteCommand,
    pub body: &'static str,
}

impl Script {
    pub fn new(body: &'static str, args: &[&str]) -> Result<Self, QuoteError> {
        let mut command = RemoteCommand::program("/bin/sh").flag("-s").flag("--");
        for arg in args {
            command = command.arg(arg)?;
        }
        Ok(Script { command, body })
    }
}

/// Adds `$1` to `~/.ssh/authorized_keys` unless it is there, creating the
/// directory and file with private modes. Refuses a symbolic link.
pub const ADD_AUTHORIZED_KEY: &str = r#"set -eu
line=$1
umask 077
dir="$HOME/.ssh"
file="$dir/authorized_keys"
mkdir -p "$dir"
if [ -L "$file" ]; then
  echo "$file is a symbolic link: lan-c0d3r does not edit it" >&2
  exit 3
fi
touch "$file"
if grep -qxF -- "$line" "$file"; then
  echo "added=0"
  exit 0
fi
if [ -s "$file" ] && [ -n "$(tail -c 1 "$file")" ]; then
  printf '\n' >> "$file"
fi
printf '%s\n' "$line" >> "$file"
echo "added=1"
"#;

/// Enrollment only accepts a native Linux/macOS shell. Do not follow a
/// symlink for either SSH path. Preserve every existing key.
pub const ENROLL_AUTHORIZED_KEY: &str = r#"set -eu
case "$(uname -s)" in Linux|Darwin) ;; *) exit 3 ;; esac
line=$1
umask 077
dir="$HOME/.ssh"
file="$dir/authorized_keys"
[ ! -L "$dir" ] && [ ! -L "$file" ] || exit 3
mkdir -p "$dir"
[ -d "$dir" ] || exit 3
if [ -e "$file" ]; then
  [ -f "$file" ] || exit 3
  if grep -qxF -- "$line" "$file"; then
    echo "added=0"
    exit 0
  fi
fi
if [ -s "$file" ] && [ -n "$(tail -c 1 "$file")" ]; then
  printf '\n' >> "$file"
fi
printf '%s\n' "$line" >> "$file"
echo "added=1"
"#;

/// Removes lines from `~/.ssh/authorized_keys`: those holding the key blob
/// `$1`, and those whose comment (last field) is exactly `$2`, lan-c0d3r'
/// mark for one machine. Lines holding the key blob `$3` always stay, and
/// when `$3` is given nothing changes unless such a line is there (so a
/// rotation never locks lan-c0d3r out). Any argument may be empty.
///
/// Values reach `awk` through the environment, which does not interpret
/// escapes as `-v` does. The file is replaced in one `mv`, mode 0600, and
/// only when something was removed.
pub const REMOVE_AUTHORIZED_KEYS: &str = r#"set -eu
drop=$1
mark=$2
keep=$3
file="$HOME/.ssh/authorized_keys"
if [ ! -e "$file" ]; then
  echo "removed=0"
  exit 0
fi
if [ -L "$file" ]; then
  echo "$file is a symbolic link: lan-c0d3r does not edit it" >&2
  exit 3
fi
umask 077
tmp="$file.lan-c0d3r.$$"
trap 'rm -f "$tmp"' EXIT
drop="$drop" mark="$mark" keep="$keep" awk '
  BEGIN { drop = ENVIRON["drop"]; mark = ENVIRON["mark"]; keep = ENVIRON["keep"] }
  keep != "" && index($0, keep) { print; next }
  drop != "" && index($0, drop) { next }
  mark != "" && $NF == mark { next }
  { print }
' "$file" > "$tmp"
if [ -n "$keep" ] && ! grep -qF -- "$keep" "$tmp"; then
  echo "the new key's line is missing: nothing was removed" >&2
  exit 4
fi
before=$(awk 'END { print NR }' "$file")
after=$(awk 'END { print NR }' "$tmp")
if [ "$before" -eq "$after" ]; then
  echo "removed=0"
  exit 0
fi
mv -f "$tmp" "$file"
echo "removed=$((before - after))"
"#;

/// Relative-to-home path where `STAGE_X11VNC_SCRIPT` writes the X11 VNC setup script.
pub const SETUP_X11VNC_PATH: &str = "~/.local/share/lan-c0d3r/setup-x11vnc.sh";

macro_rules! setup_x11vnc_body {
    () => {
        r#"#!/bin/sh
set -eu

# Sets up x11vnc bound to 127.0.0.1:5900 as a systemd service so it
# survives reboots and works on the login screen.
# Run with: sudo sh ~/.local/share/lan-c0d3r/setup-x11vnc.sh

if [ "$(id -u)" -ne 0 ]; then
  echo "Please run this script with sudo: sudo sh \"$0\"" >&2
  exit 1
fi

user="${SUDO_USER:-}"
if [ -z "$user" ] || [ "$user" = "root" ]; then
  echo "Run this via sudo from your normal user account (SUDO_USER is unset)." >&2
  exit 1
fi

home_dir=$(getent passwd "$user" | cut -d: -f6)
if [ -z "$home_dir" ] || [ ! -d "$home_dir" ]; then
  echo "Could not find home directory for user $user." >&2
  exit 1
fi

x11vnc_bin=$(command -v x11vnc 2>/dev/null || true)
if [ -z "$x11vnc_bin" ]; then
  echo "x11vnc is not installed." >&2
  if command -v apt-get >/dev/null 2>&1; then
    echo "Install it first: sudo apt-get update && sudo apt-get install -y x11vnc" >&2
  elif command -v pacman >/dev/null 2>&1; then
    echo "Install it first: sudo pacman -S --needed x11vnc" >&2
  elif command -v dnf >/dev/null 2>&1; then
    echo "Install it first: sudo dnf install -y x11vnc" >&2
  fi
  exit 1
fi

passwd_file="$home_dir/.vnc/passwd"
if [ ! -f "$passwd_file" ]; then
  echo "Choose a VNC password for $user (saved in $passwd_file):"
  su -s /bin/sh "$user" -c 'umask 077; mkdir -p "$HOME/.vnc"; exec "$1" -storepasswd' _ "$x11vnc_bin"
fi

cat > /etc/systemd/system/x11vnc.service <<EOF
[Unit]
Description=x11vnc (localhost only)
After=display-manager.service network.target

[Service]
Type=simple
ExecStart=$x11vnc_bin -auth guess -forever -loop -noxdamage -repeat -rfbauth $passwd_file -rfbport 5900 -localhost -shared
Restart=on-failure
RestartSec=3

[Install]
WantedBy=multi-user.target
EOF

systemctl daemon-reload
systemctl enable --now x11vnc.service
echo "x11vnc is enabled and running on 127.0.0.1:5900."
"#
    };
}

/// Reviewed POSIX `sh` script that configures `x11vnc` on `127.0.0.1:5900` as a
/// systemd service. Never executed with `sudo` by lan-c0d3r.
pub const SETUP_X11VNC_SCRIPT: &str = setup_x11vnc_body!();

/// Writes `SETUP_X11VNC_SCRIPT` into `~/.local/share/lan-c0d3r/setup-x11vnc.sh`
/// with mode `0600`, refusing symbolic links on both the directory and file.
pub const STAGE_X11VNC_SCRIPT: &str = concat!(
    "set -eu\n",
    "umask 077\n",
    "base=\"$HOME/.local/share\"\n",
    "dir=\"$base/lan-c0d3r\"\n",
    "file=\"$dir/setup-x11vnc.sh\"\n",
    "mkdir -p \"$base\"\n",
    "if [ -L \"$dir\" ]; then\n",
    "  echo \"$dir is a symbolic link: refusing to write\" >&2\n",
    "  exit 3\n",
    "fi\n",
    "mkdir -p \"$dir\"\n",
    "chmod 0700 \"$dir\"\n",
    "if [ -L \"$file\" ]; then\n",
    "  echo \"$file is a symbolic link: refusing to overwrite\" >&2\n",
    "  exit 3\n",
    "fi\n",
    "cat > \"$file\" <<'LAN_C0D3R_SETUP_X11VNC_EOF'\n",
    setup_x11vnc_body!(),
    "LAN_C0D3R_SETUP_X11VNC_EOF\n",
    "chmod 0600 \"$file\"\n",
    "echo \"path=$file\"\n",
);

/// Creates and enables `~/.config/systemd/user/wayvnc.service` bound to
/// `127.0.0.1:5900` (no `sudo`, refusing symlinks).
pub const ENABLE_WAYVNC_SERVICE_SCRIPT: &str = r#"set -eu
umask 077

wayvnc_bin=$(command -v wayvnc 2>/dev/null || true)
if [ -z "$wayvnc_bin" ]; then
  echo "wayvnc is not installed." >&2
  if command -v pacman >/dev/null 2>&1; then
    echo "Install it first: sudo pacman -S wayvnc" >&2
  elif command -v apt-get >/dev/null 2>&1; then
    echo "Install it first: sudo apt-get update && sudo apt-get install -y wayvnc" >&2
  elif command -v dnf >/dev/null 2>&1; then
    echo "Install it first: sudo dnf install -y wayvnc" >&2
  fi
  exit 1
fi

systemctl_bin=$(command -v systemctl 2>/dev/null || true)
if [ -z "$systemctl_bin" ]; then
  echo "systemctl is not available on this machine." >&2
  exit 1
fi

for d in "$HOME/.config" "$HOME/.config/systemd" "$HOME/.config/systemd/user"; do
  if [ -L "$d" ]; then
    echo "$d is a symbolic link: refusing to write" >&2
    exit 3
  fi
done
dir="$HOME/.config/systemd/user"
file="$dir/wayvnc.service"
mkdir -p "$dir"
if [ -L "$file" ]; then
  echo "$file is a symbolic link: refusing to overwrite" >&2
  exit 3
fi

cat > "$file" <<EOF
[Unit]
Description=wayvnc (localhost only)
After=graphical-session.target
PartOf=graphical-session.target

[Service]
ExecStart=$wayvnc_bin 127.0.0.1 5900
Restart=on-failure
RestartSec=3

[Install]
WantedBy=graphical-session.target
EOF
chmod 0600 "$file"

export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
export DBUS_SESSION_BUS_ADDRESS="${DBUS_SESSION_BUS_ADDRESS:-unix:path=$XDG_RUNTIME_DIR/bus}"
"$systemctl_bin" --user daemon-reload
"$systemctl_bin" --user enable --now wayvnc.service
echo "path=$file"
"#;

/// The `name=value` a fixed script reports on standard output, if any.
pub fn reported<'a>(stdout: &'a str, name: &str) -> Option<&'a str> {
    stdout
        .lines()
        .filter_map(|line| line.split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value)
}

/// The one-liner a person runs on the machine, as its SSH user, to add the
/// gateway's line by hand. Wrapped in `sh -c '…' _ <line>` so it works in
/// non-POSIX interactive shells such as `fish` (e.g. CachyOS) as well as
/// `sh`, `bash`, and `zsh`. The `sh -c` body avoids embedded single quotes
/// and `\\` escapes, which `fish` parses differently inside `'…'`.
pub fn install_command(line: &str) -> Result<String, QuoteError> {
    let line = quote(line)?;
    Ok(format!(
        "sh -c 'umask 077; mkdir -p \"$HOME/.ssh\"; f=\"$HOME/.ssh/authorized_keys\"; \
         grep -qxF -- \"$1\" \"$f\" 2>/dev/null || \
         {{ [ -s \"$f\" ] && [ -n \"$(tail -c 1 \"$f\")\" ] && echo; printf \"%s\\n\" \"$1\"; }} >> \"$f\"' _ {line}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    /// The shells a login can land in that are installed here: macOS logs in
    /// with zsh, most Linux machines with bash.
    fn shells() -> Vec<&'static str> {
        ["sh", "bash", "zsh", "fish"]
            .into_iter()
            .filter(|shell| {
                Command::new(shell)
                    .arg("-c")
                    .arg("true")
                    .status()
                    .is_ok_and(|s| s.success())
            })
            .collect()
    }

    /// Runs `command` in `shell` and returns the words it received.
    fn words_seen_by(shell: &str, command: &str) -> Vec<String> {
        let output = Command::new(shell)
            .arg("-c")
            // printf is supported by all these shells; the argument list is
            // parsed by the actual shell, not a second POSIX parser.
            .arg(format!("printf '%s\\0' {command}"))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .unwrap()
            .split_terminator('\0')
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn quoted_values_reach_the_shell_unchanged() {
        let values = [
            "plain",
            "it's",
            "'",
            "''",
            "$(id) `id` $HOME ${x} \\ \" ; | & > < * ? ~ #",
            "-oProxyCommand=sh",
            "",
            "ünïcödé ✓",
            r"two\\slashes",
            r"backslash-before-\'quote",
            r"trailing\",
        ];
        let command = values
            .iter()
            .map(|v| quote(v).unwrap())
            .collect::<Vec<_>>()
            .join(" ");
        for shell in shells() {
            assert_eq!(words_seen_by(shell, &command), values, "{shell}");
        }
    }

    #[test]
    fn control_characters_are_refused() {
        for bad in ["a\nb", "a\0b", "a\rb", "\x1b[31m", "tab\there"] {
            assert!(quote(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn commands_are_built_from_static_parts_and_quoted_values() {
        let command = RemoteCommand::program("tmux")
            .flag("new-session")
            .flag("-d")
            .flag("-s")
            .arg("agent; rm -rf ~")
            .unwrap();
        assert_eq!(command.as_str(), "tmux new-session -d -s 'agent; rm -rf ~'");
        assert_eq!(
            RemoteCommand::found_program("/opt/home brew/bin/colima")
                .unwrap()
                .as_str(),
            "'/opt/home brew/bin/colima'"
        );
        assert!(RemoteCommand::found_program("colima").is_err());
    }

    #[test]
    #[should_panic(expected = "not a plain program name")]
    fn programs_cannot_carry_shell_syntax() {
        RemoteCommand::program("sh -c id");
    }

    #[test]
    #[should_panic(expected = "not a plain flag")]
    fn flags_cannot_carry_shell_syntax() {
        RemoteCommand::program("ls").flag("-l;id");
    }

    #[test]
    fn scripts_take_their_values_as_arguments() {
        let script =
            Script::new(ADD_AUTHORIZED_KEY, &["from=\"10.0.0.2\",restrict key x"]).unwrap();
        assert_eq!(
            script.command.as_str(),
            r#"/bin/sh -s -- 'from="10.0.0.2",restrict key x'"#
        );
    }

    /// Runs a script as the remote side would, with `HOME` set to `home`.
    fn run(script: &Script, home: &std::path::Path) -> (i32, String, String) {
        use std::io::Write;
        let mut child = Command::new("sh")
            .arg("-c")
            .arg(script.command.as_str())
            .env("HOME", home)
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
        let output = child.wait_with_output().unwrap();
        (
            output.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    }

    fn temp_home(name: &str) -> std::path::PathBuf {
        let home =
            std::env::temp_dir().join(format!("lan-c0d3r-remote-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        home
    }

    #[cfg(unix)]
    #[test]
    fn adding_and_removing_lines() {
        use std::os::unix::fs::PermissionsExt;
        let home = temp_home("edit");
        let file = home.join(".ssh/authorized_keys");
        let old = r#"from="10.0.0.2",restrict,pty ssh-ed25519 AAAAOLD lan-c0d3r:g:1"#;
        let new = r#"from="10.0.0.2",restrict,pty ssh-ed25519 AAAANEW lan-c0d3r:g:1"#;

        let add = |line| Script::new(ADD_AUTHORIZED_KEY, &[line]).unwrap();
        assert_eq!(
            run(&add(old), &home),
            (0, "added=1\n".into(), String::new())
        );
        assert_eq!(run(&add(old), &home).1, "added=0\n", "no duplicates");
        let mode =
            |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&home.join(".ssh")), 0o700);
        assert_eq!(mode(&file), 0o600);

        // Someone else's line, without a final newline.
        let mut content = std::fs::read_to_string(&file).unwrap();
        content.push_str("ssh-ed25519 AAAAMINE me@laptop");
        std::fs::write(&file, content).unwrap();
        assert_eq!(run(&add(new), &home).1, "added=1\n");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            format!("{old}\nssh-ed25519 AAAAMINE me@laptop\n{new}\n")
        );

        let remove =
            |drop, mark, keep| Script::new(REMOVE_AUTHORIZED_KEYS, &[drop, mark, keep]).unwrap();
        let (code, _, stderr) = run(&remove("AAAAOLD", "", "AAAAGONE"), &home);
        assert_eq!(code, 4, "refuses to drop the old line without the new one");
        assert!(stderr.contains("new key's line is missing"));
        assert_eq!(
            run(&remove("AAAAOLD", "", "AAAANEW"), &home).1,
            "removed=1\n"
        );
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            format!("ssh-ed25519 AAAAMINE me@laptop\n{new}\n")
        );
        assert_eq!(mode(&file), 0o600);
        assert_eq!(run(&remove("AAAAOLD", "", ""), &home).1, "removed=0\n");
        assert_eq!(run(&remove("AAAANEW", "", ""), &home).1, "removed=1\n");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "ssh-ed25519 AAAAMINE me@laptop\n"
        );
        let leftovers: Vec<_> = std::fs::read_dir(home.join(".ssh")).unwrap().collect();
        assert_eq!(leftovers.len(), 1, "no temporary files left");

        std::fs::remove_dir_all(&home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_machines_mark_removes_only_its_own_lines() {
        let home = temp_home("mark");
        let file = home.join(".ssh/authorized_keys");
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        let content = [
            "from=\"10.0.0.2\",restrict,pty ssh-ed25519 AAAASTALE lan-c0d3r:g:1",
            "from=\"10.0.0.2\",restrict,pty ssh-ed25519 AAAATWELVE lan-c0d3r:g:12",
            "from=\"10.0.0.2\",restrict,pty ssh-ed25519 AAAAOTHERGW lan-c0d3r:h:1",
            "from=\"10.0.0.2\",restrict,pty ssh-ed25519 AAAACURRENT lan-c0d3r:g:1",
            "ssh-ed25519 AAAAMINE lan-c0d3r:g:1 by hand",
        ]
        .join("\n");
        std::fs::write(&file, &content).unwrap();
        let remove =
            |drop, mark, keep| Script::new(REMOVE_AUTHORIZED_KEYS, &[drop, mark, keep]).unwrap();

        // After a reset: the stale line goes, the current one stays.
        assert_eq!(
            run(&remove("", "lan-c0d3r:g:1", "AAAACURRENT"), &home).1,
            "removed=1\n"
        );
        let left = std::fs::read_to_string(&file).unwrap();
        assert!(!left.contains("AAAASTALE"));
        for kept in ["AAAATWELVE", "AAAAOTHERGW", "AAAACURRENT", "AAAAMINE"] {
            assert!(left.contains(kept), "{kept}");
        }
        // Unenrolling: everything of this machine's goes.
        assert_eq!(
            run(&remove("AAAACURRENT", "lan-c0d3r:g:1", ""), &home).1,
            "removed=1\n"
        );
        assert_eq!(
            std::fs::read_to_string(&file).unwrap().lines().count(),
            3,
            "the other machine's, the other gateway's and the hand-made line stay"
        );
        assert_eq!(reported("x=1\nremoved=2\n", "removed"), Some("2"));
        assert_eq!(reported("removed=2", "added"), None);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn automatic_setup_refuses_linked_ssh_directory() {
        let home = temp_home("enroll-link");
        let other = home.join("other");
        std::fs::create_dir_all(&other).unwrap();
        std::os::unix::fs::symlink(&other, home.join(".ssh")).unwrap();
        let (code, _, _) = run(
            &Script::new(ENROLL_AUTHORIZED_KEY, &["line"]).unwrap(),
            &home,
        );
        assert_ne!(code, 0);
        assert!(!other.join("authorized_keys").exists());
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn symbolic_links_are_left_alone() {
        let home = temp_home("link");
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        std::fs::write(home.join("real"), "x\n").unwrap();
        std::os::unix::fs::symlink(home.join("real"), home.join(".ssh/authorized_keys")).unwrap();
        let (code, _, stderr) = run(&Script::new(ADD_AUTHORIZED_KEY, &["line"]).unwrap(), &home);
        assert_eq!(code, 3);
        assert!(stderr.contains("symbolic link"));
        assert_eq!(std::fs::read_to_string(home.join("real")).unwrap(), "x\n");
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn enable_wayvnc_service_script_is_valid_sh_and_checks_symlinks() {
        use std::os::unix::fs::PermissionsExt;

        let home = temp_home("wayvnc-svc");
        let bin = home.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let fake_wayvnc = bin.join("wayvnc");
        std::fs::write(&fake_wayvnc, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&fake_wayvnc, std::fs::Permissions::from_mode(0o755)).unwrap();
        let fake_systemctl = bin.join("systemctl");
        std::fs::write(&fake_systemctl, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&fake_systemctl, std::fs::Permissions::from_mode(0o755)).unwrap();

        let path_env = format!("{}:/usr/bin:/bin", bin.display());
        let out = Command::new("/bin/sh")
            .arg("-s")
            .env("HOME", &home)
            .env("PATH", &path_env)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .and_then(|mut child| {
                use std::io::Write;
                child
                    .stdin
                    .take()
                    .unwrap()
                    .write_all(ENABLE_WAYVNC_SERVICE_SCRIPT.as_bytes())?;
                child.wait_with_output()
            })
            .unwrap();
        assert!(
            out.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let unit = home.join(".config/systemd/user/wayvnc.service");
        let content = std::fs::read_to_string(&unit).unwrap();
        assert!(content.contains(&format!(
            "ExecStart={} 127.0.0.1 5900",
            fake_wayvnc.display()
        )));
        assert_eq!(
            std::fs::metadata(&unit).unwrap().permissions().mode() & 0o777,
            0o600
        );
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn stage_x11vnc_script_writes_private_file_and_refuses_symlinks() {
        use std::os::unix::fs::PermissionsExt;

        let home = temp_home("stage-vnc");
        let (code, stdout, stderr) = run(&Script::new(STAGE_X11VNC_SCRIPT, &[]).unwrap(), &home);
        assert_eq!(code, 0, "stderr: {stderr}");
        let target = home.join(".local/share/lan-c0d3r/setup-x11vnc.sh");
        assert_eq!(reported(&stdout, "path"), target.to_str());
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            SETUP_X11VNC_SCRIPT
        );
        let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        // Verify the staged script parses cleanly under /bin/sh.
        let status = Command::new("sh").arg("-n").arg(&target).status().unwrap();
        assert!(status.success(), "setup-x11vnc.sh failed sh -n");

        // Replace with a symlink and confirm it is refused.
        let decoy = home.join("decoy");
        std::fs::write(&decoy, "keep").unwrap();
        std::fs::remove_file(&target).unwrap();
        std::os::unix::fs::symlink(&decoy, &target).unwrap();
        let (code, _, stderr) = run(&Script::new(STAGE_X11VNC_SCRIPT, &[]).unwrap(), &home);
        assert_eq!(code, 3);
        assert!(stderr.contains("symbolic link"));
        assert_eq!(std::fs::read_to_string(&decoy).unwrap(), "keep");
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_install_command_works_in_every_shell() {
        let line = r#"from="10.0.0.2",restrict,pty,port-forwarding,permitopen="127.0.0.1:5900" ssh-ed25519 AAAAKEY lan-c0d3r:g:1"#;
        let command = install_command(line).unwrap();
        assert!(command.starts_with("sh -c '"));
        assert!(!command.contains(r"\'"));
        assert!(!command.contains(r"\\"));
        let mut install_shells = shells();
        if Command::new("fish")
            .arg("-c")
            .arg("true")
            .status()
            .is_ok_and(|s| s.success())
        {
            install_shells.push("fish");
        }
        for shell in install_shells {
            let home = temp_home(&format!("install-{shell}"));
            std::fs::create_dir_all(home.join(".ssh")).unwrap();
            std::fs::write(home.join(".ssh/authorized_keys"), "ssh-ed25519 AAAAMINE me").unwrap();
            for _ in 0..2 {
                let status = Command::new(shell)
                    .arg("-c")
                    .arg(&command)
                    .env("HOME", &home)
                    .status()
                    .unwrap();
                assert!(status.success(), "{shell}");
            }
            assert_eq!(
                std::fs::read_to_string(home.join(".ssh/authorized_keys")).unwrap(),
                format!("ssh-ed25519 AAAAMINE me\n{line}\n"),
                "{shell}: added once, after a newline"
            );
            std::fs::remove_dir_all(&home).unwrap();
        }
    }
}

#[cfg(test)]
mod windows_command_tests {
    use super::*;
    #[test]
    fn powershell_encoding_and_fixed_launcher() {
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert!(
            RemoteCommand::windows_powershell("Hi")
                .as_str()
                .ends_with("SABpAA==")
        );
        let cmd = RemoteCommand::windows_managed_helper("codex");
        assert!(
            cmd.as_str()
                .contains(r#"%LOCALAPPDATA%\lan-c0d3r\bin\lan-c0d3r-session.exe"#)
        );
        assert!(cmd.as_str().contains("attach codex"));
    }
}
