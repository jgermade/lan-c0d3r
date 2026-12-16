//! Command-line arguments.

use std::net::SocketAddr;
use std::path::PathBuf;

pub const DEFAULT_LISTEN: &str = "127.0.0.1:8080";

pub const USAGE: &str = "\
Usage: lan-coders [serve] [--listen ADDRESS] [--data-dir DIR]
       lan-coders --version | --help

Commands:
  serve                Run the web server (the default)

Options:
  --listen ADDRESS     Address and port to listen on [default: 127.0.0.1:8080].
                       Loopback only until access control lands (milestone M5).
  --data-dir DIR       Where the database lives [default: $LAN_CODERS_DATA_DIR,
                       else $XDG_DATA_HOME/lan-coders, else
                       ~/.local/share/lan-coders]
  -V, --version        Print the version
  -h, --help           Print this help

Environment:
  LAN_CODERS_LOG       Log level: error, warn, info (default), debug or trace
  LAN_CODERS_DATA_DIR  Default for --data-dir";

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Serve {
        listen: SocketAddr,
        data_dir: PathBuf,
    },
    Version,
    Help,
}

/// Parses the arguments that follow the program name. `env` reads
/// environment variables (`std::env::var` outside tests).
pub fn parse(
    args: impl IntoIterator<Item = String>,
    env: impl Fn(&str) -> Option<String>,
) -> Result<Command, String> {
    let mut args = args.into_iter().peekable();
    if args.peek().map(String::as_str) == Some("serve") {
        args.next();
    }
    let mut listen = None;
    let mut data_dir = None;
    while let Some(arg) = args.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value.to_string())),
            _ => (arg.as_str(), None),
        };
        let mut value = |what: &str| {
            inline
                .clone()
                .or_else(|| args.next())
                .filter(|value| !value.is_empty())
                .ok_or(format!("{name} needs {what}"))
        };
        match name {
            "-V" | "--version" if inline.is_none() => return Ok(Command::Version),
            "-h" | "--help" if inline.is_none() => return Ok(Command::Help),
            "--listen" => listen = Some(parse_listen(&value("an address")?)?),
            "--data-dir" => data_dir = Some(PathBuf::from(value("a directory")?)),
            _ => return Err(format!("unexpected argument: {arg}")),
        }
    }
    let listen = match listen {
        Some(listen) => listen,
        None => parse_listen(DEFAULT_LISTEN)?,
    };
    let data_dir = match data_dir {
        Some(data_dir) => data_dir,
        None => default_data_dir(&env)?,
    };
    Ok(Command::Serve { listen, data_dir })
}

/// `$LAN_CODERS_DATA_DIR`, else `$XDG_DATA_HOME/lan-coders`, else
/// `$HOME/.local/share/lan-coders`. Relative values are ignored, as the XDG
/// specification asks.
fn default_data_dir(env: &impl Fn(&str) -> Option<String>) -> Result<PathBuf, String> {
    let absolute = |name: &str| {
        env(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    if let Some(dir) = absolute("LAN_CODERS_DATA_DIR") {
        return Ok(dir);
    }
    if let Some(dir) = absolute("XDG_DATA_HOME") {
        return Ok(dir.join("lan-coders"));
    }
    if let Some(home) = absolute("HOME") {
        return Ok(home.join(".local/share/lan-coders"));
    }
    Err("no data directory: pass --data-dir or set LAN_CODERS_DATA_DIR".into())
}

/// An address to listen on. There is no access control yet, so anything but
/// a loopback address is refused (STACK.md, security invariant 1).
fn parse_listen(value: &str) -> Result<SocketAddr, String> {
    let address: SocketAddr = value
        .parse()
        .map_err(|_| format!("not an address and port: {value} (such as 127.0.0.1:8080)"))?;
    if !address.ip().is_loopback() {
        return Err(format!(
            "refusing to listen on {address}: until access control lands (M5), \
             lan-coders only listens on loopback addresses"
        ));
    }
    Ok(address)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(name: &str) -> Option<String> {
        (name == "HOME").then(|| "/home/coder".to_string())
    }

    fn parse_args(args: &[&str]) -> Result<Command, String> {
        parse(args.iter().map(|arg| arg.to_string()), env)
    }

    const DATA_DIR: &str = "/home/coder/.local/share/lan-coders";

    fn serve_on(address: &str) -> Result<Command, String> {
        Ok(Command::Serve {
            listen: address.parse().unwrap(),
            data_dir: DATA_DIR.into(),
        })
    }

    #[test]
    fn serves_on_loopback_by_default() {
        assert_eq!(parse_args(&[]), serve_on("127.0.0.1:8080"));
        assert_eq!(parse_args(&["serve"]), serve_on("127.0.0.1:8080"));
    }

    #[test]
    fn takes_a_listen_address() {
        assert_eq!(
            parse_args(&["--listen", "127.0.0.1:9000"]),
            serve_on("127.0.0.1:9000")
        );
        assert_eq!(
            parse_args(&["serve", "--listen=[::1]:9000"]),
            serve_on("[::1]:9000")
        );
    }

    #[test]
    fn refuses_non_loopback_addresses() {
        for address in ["0.0.0.0:8080", "192.168.1.10:8080", "[::]:8080"] {
            let error = parse_args(&["--listen", address]).unwrap_err();
            assert!(
                error.contains("only listens on loopback"),
                "{address}: {error}"
            );
        }
    }

    #[test]
    fn reports_bad_arguments() {
        assert!(
            parse_args(&["--listen"])
                .unwrap_err()
                .contains("needs an address")
        );
        assert!(
            parse_args(&["--listen", "localhost"])
                .unwrap_err()
                .contains("not an address")
        );
        assert!(
            parse_args(&["--port", "1"])
                .unwrap_err()
                .contains("unexpected argument")
        );
        assert!(
            parse_args(&["serve", "serve"])
                .unwrap_err()
                .contains("unexpected argument")
        );
        assert!(
            parse_args(&["--version=1"])
                .unwrap_err()
                .contains("unexpected argument")
        );
    }

    #[test]
    fn data_directory_from_arguments_or_environment() {
        let data_dir = |args: &[&str], vars: &[(&str, &str)]| {
            let vars: Vec<(String, String)> = vars
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            let env =
                move |name: &str| vars.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone());
            match parse(args.iter().map(|arg| arg.to_string()), env) {
                Ok(Command::Serve { data_dir, .. }) => Ok(data_dir),
                Ok(other) => panic!("{other:?}"),
                Err(error) => Err(error),
            }
        };
        let home = [("HOME", "/home/coder")];
        assert_eq!(data_dir(&[], &home), Ok(DATA_DIR.into()));
        assert_eq!(
            data_dir(&["--data-dir", "/srv/lc"], &home),
            Ok("/srv/lc".into())
        );
        assert_eq!(data_dir(&["--data-dir=data"], &home), Ok("data".into()));
        assert_eq!(
            data_dir(&[], &[("HOME", "/h"), ("XDG_DATA_HOME", "/xdg")]),
            Ok("/xdg/lan-coders".into())
        );
        assert_eq!(
            data_dir(
                &[],
                &[
                    ("HOME", "/h"),
                    ("XDG_DATA_HOME", "relative"),
                    ("LAN_CODERS_DATA_DIR", "/var/lib/lan-coders")
                ]
            ),
            Ok("/var/lib/lan-coders".into())
        );
        assert_eq!(
            data_dir(&[], &[("HOME", "/h"), ("XDG_DATA_HOME", "relative")]),
            Ok("/h/.local/share/lan-coders".into()),
            "relative XDG_DATA_HOME is ignored"
        );
        assert!(data_dir(&[], &[]).unwrap_err().contains("--data-dir"));
        assert!(
            data_dir(&["--data-dir"], &home)
                .unwrap_err()
                .contains("needs a directory")
        );
        assert!(
            data_dir(&["--data-dir="], &home)
                .unwrap_err()
                .contains("needs a directory")
        );
    }

    #[test]
    fn version_and_help() {
        assert_eq!(parse_args(&["--version"]), Ok(Command::Version));
        assert_eq!(parse_args(&["-V"]), Ok(Command::Version));
        assert_eq!(parse_args(&["serve", "-h"]), Ok(Command::Help));
    }
}
