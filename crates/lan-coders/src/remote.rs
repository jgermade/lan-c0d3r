//! Commands for a machine's shell (STACK.md, security invariant 11).
//!
//! SSH sends a command as one string, which the remote login shell (zsh on
//! macOS, usually bash on Linux) parses. So every command is built here:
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

/// Quotes `value` as one POSIX shell word: `'…'`, with each `'` written as
/// `'\''`. Control characters are refused: no value lan-coders sends needs
/// them, and a newline or NUL in an argument is how quoting bugs start.
pub fn quote(value: &str) -> Result<String, QuoteError> {
    if value.chars().any(char::is_control) {
        return Err(QuoteError(
            "control characters cannot be sent to a remote shell",
        ));
    }
    Ok(format!("'{}'", value.replace('\'', r"'\''")))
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

    pub fn as_str(&self) -> &str {
        &self.0
    }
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
  echo "$file is a symbolic link: lan-coders does not edit it" >&2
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

/// Removes lines from `~/.ssh/authorized_keys`: those holding the key blob
/// `$1`, and those whose comment (last field) is exactly `$2`, lan-coders'
/// mark for one machine. Lines holding the key blob `$3` always stay, and
/// when `$3` is given nothing changes unless such a line is there (so a
/// rotation never locks lan-coders out). Any argument may be empty.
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
  echo "$file is a symbolic link: lan-coders does not edit it" >&2
  exit 3
fi
umask 077
tmp="$file.lan-coders.$$"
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

/// The `name=value` a fixed script reports on standard output, if any.
pub fn reported<'a>(stdout: &'a str, name: &str) -> Option<&'a str> {
    stdout
        .lines()
        .filter_map(|line| line.split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value)
}

/// The one-liner a person runs on the machine, as its SSH user, to add the
/// gateway's line by hand. Same rules as `ADD_AUTHORIZED_KEY`, for zsh and
/// bash.
pub fn install_command(line: &str) -> Result<String, QuoteError> {
    let line = quote(line)?;
    Ok(format!(
        "umask 077; mkdir -p ~/.ssh; f=~/.ssh/authorized_keys; grep -qxF {line} \"$f\" 2>/dev/null || \
         {{ [ -s \"$f\" ] && [ -n \"$(tail -c 1 \"$f\")\" ] && echo; printf '%s\\n' {line}; }} >> \"$f\""
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    /// The shells a login can land in that are installed here: macOS logs in
    /// with zsh, most Linux machines with bash.
    fn shells() -> Vec<&'static str> {
        ["sh", "bash", "zsh"]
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
            .arg(format!(
                "for word in {command}; do printf '%s\\0' \"$word\"; done"
            ))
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
            std::env::temp_dir().join(format!("lan-coders-remote-{name}-{}", std::process::id()));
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
        let old = r#"from="10.0.0.2",restrict,pty ssh-ed25519 AAAAOLD lan-coders:g:1"#;
        let new = r#"from="10.0.0.2",restrict,pty ssh-ed25519 AAAANEW lan-coders:g:1"#;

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
            "from=\"10.0.0.2\",restrict,pty ssh-ed25519 AAAASTALE lan-coders:g:1",
            "from=\"10.0.0.2\",restrict,pty ssh-ed25519 AAAATWELVE lan-coders:g:12",
            "from=\"10.0.0.2\",restrict,pty ssh-ed25519 AAAAOTHERGW lan-coders:h:1",
            "from=\"10.0.0.2\",restrict,pty ssh-ed25519 AAAACURRENT lan-coders:g:1",
            "ssh-ed25519 AAAAMINE lan-coders:g:1 by hand",
        ]
        .join("\n");
        std::fs::write(&file, &content).unwrap();
        let remove =
            |drop, mark, keep| Script::new(REMOVE_AUTHORIZED_KEYS, &[drop, mark, keep]).unwrap();

        // After a reset: the stale line goes, the current one stays.
        assert_eq!(
            run(&remove("", "lan-coders:g:1", "AAAACURRENT"), &home).1,
            "removed=1\n"
        );
        let left = std::fs::read_to_string(&file).unwrap();
        assert!(!left.contains("AAAASTALE"));
        for kept in ["AAAATWELVE", "AAAAOTHERGW", "AAAACURRENT", "AAAAMINE"] {
            assert!(left.contains(kept), "{kept}");
        }
        // Unenrolling: everything of this machine's goes.
        assert_eq!(
            run(&remove("AAAACURRENT", "lan-coders:g:1", ""), &home).1,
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
    fn the_install_command_works_in_every_shell() {
        let line = r#"from="10.0.0.2",restrict,pty ssh-ed25519 AAAAKEY lan-coders:g:1"#;
        let command = install_command(line).unwrap();
        for shell in shells() {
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
