//! Running as the systemd service that `setup.sh` installs: telling systemd
//! when `serve` is ready, and refusing a data directory that belongs to
//! another user.

use std::ffi::OsStr;
use std::io;
use std::path::Path;

/// The service's data directory. When it exists it is the default for every
/// command, after `--data-dir` and `$LAN_CODERS_DATA_DIR` (see `cli`).
pub const SYSTEM_DATA_DIR: &str = "/var/lib/lan-coders";

/// Tells systemd that the server is up (`Type=notify`), when systemd started
/// it with `$NOTIFY_SOCKET`. Elsewhere it does nothing. `systemctl start`
/// returns only after this, so the installer prints the setup link once
/// `serve` has stored its names, and sees a server that failed to start.
pub fn notify_ready() {
    let Some(socket) = std::env::var_os("NOTIFY_SOCKET") else {
        return;
    };
    if let Err(error) = notify(&socket, "READY=1") {
        tracing::warn!(%error, "could not tell systemd that the server is ready");
    }
}

/// Sends one message to systemd's notification socket: a path, or an
/// abstract name written `@name`.
#[cfg(target_os = "linux")]
pub fn notify(socket: &OsStr, message: &str) -> io::Result<()> {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::net::{SocketAddr, UnixDatagram};

    let address = match socket.as_bytes() {
        [b'@', name @ ..] => SocketAddr::from_abstract_name(name)?,
        [b'/', ..] => SocketAddr::from_pathname(Path::new(socket))?,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "NOTIFY_SOCKET is neither a path nor an abstract name",
            ));
        }
    };
    UnixDatagram::unbound()?.send_to_addr(message.as_bytes(), &address)?;
    Ok(())
}

/// systemd runs only on Linux.
#[cfg(not(target_os = "linux"))]
pub fn notify(_socket: &OsStr, _message: &str) -> io::Result<()> {
    Ok(())
}

/// Refuses `data_dir` when it exists and belongs to another user. Run as
/// root, a command would leave files there that the service's user cannot
/// read, and the service would no longer start; run as anyone else, it
/// would fail on the directory's permissions. `command` is the command line,
/// for the hint.
pub fn check_owner(data_dir: &Path, command: &str) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;

        let Ok(dir) = std::fs::metadata(data_dir) else {
            // Missing: it is made as this user.
            return Ok(());
        };
        // /proc/self belongs to the process's effective user.
        let Ok(me) = std::fs::metadata("/proc/self") else {
            return Ok(());
        };
        if dir.uid() != me.uid() {
            let passwd = std::fs::read_to_string("/etc/passwd").unwrap_or_default();
            return Err(owner_problem(
                data_dir,
                dir.uid(),
                user_name(&passwd, dir.uid()),
                command,
            ));
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (data_dir, command);
    Ok(())
}

fn owner_problem(data_dir: &Path, uid: u32, name: Option<&str>, command: &str) -> String {
    let (who, sudo_user) = match name {
        Some(name) => (format!("the user {name}"), name.to_string()),
        None => (format!("the user with id {uid}"), format!("'#{uid}'")),
    };
    format!(
        "{} belongs to {who}, and this runs as another user. Run it as {who}:\n\n  \
         sudo -u {sudo_user} lan-coders {command}",
        data_dir.display()
    )
}

/// The name `/etc/passwd` gives to `uid`.
fn user_name(passwd: &str, uid: u32) -> Option<&str> {
    passwd.lines().find_map(|line| {
        let mut fields = line.split(':');
        let name = fields.next()?;
        let id = fields.nth(1)?;
        (id.parse() == Ok(uid) && !name.is_empty()).then_some(name)
    })
}

/// The command line as it can be typed again: arguments that need it are
/// single-quoted.
pub fn command_line(args: impl IntoIterator<Item = String>) -> String {
    args.into_iter()
        .map(|arg| {
            let plain = !arg.is_empty()
                && arg
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_./:=@,+%[]".contains(&byte));
            if plain {
                arg
            } else {
                format!("'{}'", arg.replace('\'', r"'\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSWD: &str = "root:x:0:0:root:/root:/bin/bash\n\
        lan-coders:x:998:998::/var/lib/lan-coders:/usr/sbin/nologin\n\
        broken\n";

    #[test]
    fn names_the_owner_and_the_command_to_run() {
        assert_eq!(user_name(PASSWD, 998), Some("lan-coders"));
        assert_eq!(user_name(PASSWD, 0), Some("root"));
        assert_eq!(user_name(PASSWD, 1000), None);

        let problem = owner_problem(
            Path::new("/var/lib/lan-coders"),
            998,
            Some("lan-coders"),
            "setup-url",
        );
        assert!(
            problem.starts_with("/var/lib/lan-coders belongs to the user lan-coders"),
            "{problem}"
        );
        assert!(
            problem.ends_with("sudo -u lan-coders lan-coders setup-url"),
            "{problem}"
        );
        let problem = owner_problem(Path::new("/srv/lc"), 1234, None, "totp reset");
        assert!(problem.contains("the user with id 1234"), "{problem}");
        assert!(
            problem.ends_with("sudo -u '#1234' lan-coders totp reset"),
            "{problem}"
        );
    }

    #[test]
    fn quotes_what_the_shell_would_split() {
        let line = |args: &[&str]| command_line(args.iter().map(|arg| arg.to_string()));
        assert_eq!(
            line(&["setup-url", "--listen", "[::]:8443", "--data-dir=/srv/lc"]),
            "setup-url --listen [::]:8443 --data-dir=/srv/lc"
        );
        assert_eq!(
            line(&["--data-dir", "/my data", "it's", ""]),
            r"--data-dir '/my data' 'it'\''s' ''"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn notifies_on_a_path_or_an_abstract_socket() {
        use std::os::linux::net::SocketAddrExt;
        use std::os::unix::net::{SocketAddr, UnixDatagram};

        let path = std::env::temp_dir().join(format!("lan-coders-notify-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let receiver = UnixDatagram::bind(&path).unwrap();
        notify(path.as_os_str(), "READY=1").unwrap();
        let mut buffer = [0; 64];
        let read = receiver.recv(&mut buffer).unwrap();
        assert_eq!(&buffer[..read], b"READY=1");
        std::fs::remove_file(&path).unwrap();

        let name = format!("lan-coders-notify-{}", std::process::id());
        let receiver =
            UnixDatagram::bind_addr(&SocketAddr::from_abstract_name(name.as_bytes()).unwrap())
                .unwrap();
        notify(OsStr::new(&format!("@{name}")), "READY=1").unwrap();
        let read = receiver.recv(&mut buffer).unwrap();
        assert_eq!(&buffer[..read], b"READY=1");

        assert!(notify(OsStr::new("relative"), "READY=1").is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_directory_of_ones_own_or_a_missing_one_is_fine() {
        let dir = std::env::temp_dir();
        assert_eq!(
            check_owner(&dir.join("lan-coders-no-such-dir"), "serve"),
            Ok(())
        );
        let mine = dir.join(format!("lan-coders-owner-{}", std::process::id()));
        std::fs::create_dir_all(&mine).unwrap();
        assert_eq!(check_owner(&mine, "serve"), Ok(()));
        std::fs::remove_dir(&mine).unwrap();
    }
}
