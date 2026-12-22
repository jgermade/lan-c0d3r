//! Command-line arguments.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use crate::net::is_dns_name;

pub const DEFAULT_LISTEN: &str = "0.0.0.0:8443";

pub const USAGE: &str = "\
Usage: lan-c0d3r [serve] [--listen ADDRESS] [--name NAME]... [--data-dir DIR]
       lan-c0d3r setup-url [--listen ADDRESS] [--name NAME]... [--data-dir DIR]
       lan-c0d3r totp reset [--yes] [--data-dir DIR]
       lan-c0d3r remove-machines [--yes] [--data-dir DIR]
       lan-c0d3r verify-release VERSION
       lan-c0d3r --version | --help

Commands:
  verify-release       Verify SHA256SUMS and its Sigstore bundle in the
                       current directory for VERSION (for example 1.2.3)
  serve                Run the web server (the default)
  setup-url            Print a new first-run setup link; it replaces any
                       earlier one
  totp reset           Remove the authenticator secret and every signed-in
                       device, then print a new setup link
  remove-machines      Before uninstalling: remove lan-c0d3r' line from
                       each machine's authorized_keys, over SSH, and then the
                       machine. One it cannot reach stays, to try again.
                       Stop the service first.

Options:
  --listen ADDRESS     Where the LAN listener (HTTPS) listens
                       [default: 0.0.0.0:8443]. setup-url and totp reset
                       default to what serve last used.
  --name NAME          A name the gateway answers to on the LAN besides its
                       hostname and <hostname>.local; repeat for more
  --data-dir DIR       Where the database and the certificate live
                       [default: $LAN_C0D3R_DATA_DIR, else the service's
                       /var/lib/lan-c0d3r if it exists, else
                       $XDG_DATA_HOME/lan-c0d3r, else
                       ~/.local/share/lan-c0d3r]. One that belongs to
                       another user is refused: run lan-c0d3r as that
                       user (sudo -u lan-c0d3r lan-c0d3r ...).
  --yes                totp reset, remove-machines: do not ask first
  -V, --version        Print the version
  -h, --help           Print this help

Environment:
  LAN_C0D3R_LOG       Log level: error, warn, info (default), debug or trace
  LAN_C0D3R_DATA_DIR  Default for --data-dir";

/// The LAN listener's options, as given.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct LanOptions {
    pub listen: Option<SocketAddr>,
    /// `--name` values, in lower case.
    pub names: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Serve { lan: LanOptions, data_dir: PathBuf },
    SetupUrl { lan: LanOptions, data_dir: PathBuf },
    TotpReset { yes: bool, data_dir: PathBuf },
    RemoveMachines { yes: bool, data_dir: PathBuf },
    VerifyRelease(String),
    HostTerminalHelper,
    Version,
    Help,
}

/// Parses the arguments that follow the program name. `env` reads
/// environment variables (`std::env::var` outside tests). `system_data_dir`
/// is the service's data directory (`service::SYSTEM_DATA_DIR`) when it
/// exists.
pub fn parse(
    args: impl IntoIterator<Item = String>,
    env: impl Fn(&str) -> Option<String>,
    system_data_dir: Option<&Path>,
) -> Result<Command, String> {
    let mut args = args.into_iter().peekable();
    #[derive(PartialEq)]
    enum Which {
        Serve,
        SetupUrl,
        TotpReset,
        RemoveMachines,
    }
    let which = match args.peek().map(String::as_str) {
        Some("host-terminal-helper") => {
            args.next();
            return if args.next().is_none() {
                Ok(Command::HostTerminalHelper)
            } else {
                Err("host-terminal-helper takes no arguments".into())
            };
        }
        Some("verify-release") => {
            args.next();
            return match (args.next(), args.next()) {
                (Some(version), None) if crate::web::updates::version(&version).is_some() => {
                    Ok(Command::VerifyRelease(version))
                }
                _ => Err("verify-release needs one version, for example 1.2.3".into()),
            };
        }
        Some("serve") => {
            args.next();
            Which::Serve
        }
        Some("setup-url") => {
            args.next();
            Which::SetupUrl
        }
        Some("totp") => {
            args.next();
            match args.next().as_deref() {
                Some("reset") => Which::TotpReset,
                _ => return Err("totp needs a command: reset".into()),
            }
        }
        Some("remove-machines") => {
            args.next();
            Which::RemoveMachines
        }
        _ => Which::Serve,
    };
    let mut lan = LanOptions::default();
    let mut data_dir = None;
    let mut yes = false;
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
        let lan_option = matches!(which, Which::Serve | Which::SetupUrl);
        let asks = matches!(which, Which::TotpReset | Which::RemoveMachines);
        match name {
            "-V" | "--version" if inline.is_none() => return Ok(Command::Version),
            "-h" | "--help" if inline.is_none() => return Ok(Command::Help),
            "--listen" if lan_option => lan.listen = Some(parse_listen(&value("an address")?)?),
            "--name" if lan_option => lan.names.push(parse_name(&value("a host name")?)?),
            "--data-dir" => data_dir = Some(PathBuf::from(value("a directory")?)),
            "--yes" if asks && inline.is_none() => yes = true,
            _ => return Err(format!("unexpected argument: {arg}")),
        }
    }
    let data_dir = match data_dir {
        Some(data_dir) => data_dir,
        None => default_data_dir(&env, system_data_dir)?,
    };
    Ok(match which {
        Which::Serve => Command::Serve { lan, data_dir },
        Which::SetupUrl => Command::SetupUrl { lan, data_dir },
        Which::TotpReset => Command::TotpReset { yes, data_dir },
        Which::RemoveMachines => Command::RemoveMachines { yes, data_dir },
    })
}

/// The address `serve` listens on when not told.
pub fn default_listen() -> SocketAddr {
    DEFAULT_LISTEN.parse().expect("a valid default")
}

/// `$LAN_C0D3R_DATA_DIR`, else the service's directory if it exists, else
/// `$XDG_DATA_HOME/lan-c0d3r`, else `$HOME/.local/share/lan-c0d3r`.
/// Relative values are ignored, as the XDG specification asks. With the
/// service installed, a command typed on the gateway then works on the
/// service's data rather than on an empty database of its own.
fn default_data_dir(
    env: &impl Fn(&str) -> Option<String>,
    system_data_dir: Option<&Path>,
) -> Result<PathBuf, String> {
    let absolute = |name: &str| {
        env(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    if let Some(dir) = absolute("LAN_C0D3R_DATA_DIR") {
        return Ok(dir);
    }
    if let Some(dir) = system_data_dir {
        return Ok(dir.to_path_buf());
    }
    if let Some(dir) = absolute("XDG_DATA_HOME") {
        return Ok(dir.join("lan-c0d3r"));
    }
    if let Some(home) = absolute("HOME") {
        return Ok(home.join(".local/share/lan-c0d3r"));
    }
    Err("no data directory: pass --data-dir or set LAN_C0D3R_DATA_DIR".into())
}

/// An address to listen on: any, now that the LAN listener has HTTPS and
/// TOTP (STACK.md, security invariant 1).
fn parse_listen(value: &str) -> Result<SocketAddr, String> {
    value
        .parse()
        .map_err(|_| format!("not an address and port: {value} (such as 0.0.0.0:8443)"))
}

fn parse_name(value: &str) -> Result<String, String> {
    let name = value.to_ascii_lowercase();
    if !is_dns_name(&name) || name.parse::<std::net::IpAddr>().is_ok() {
        return Err(format!(
            "not a host name: {value} (addresses need no --name: any works)"
        ));
    }
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(name: &str) -> Option<String> {
        (name == "HOME").then(|| "/home/coder".to_string())
    }

    fn parse_args(args: &[&str]) -> Result<Command, String> {
        parse(args.iter().map(|arg| arg.to_string()), env, None)
    }

    const DATA_DIR: &str = "/home/coder/.local/share/lan-c0d3r";

    fn serve(listen: Option<&str>, names: &[&str]) -> Result<Command, String> {
        Ok(Command::Serve {
            lan: LanOptions {
                listen: listen.map(|listen| listen.parse().unwrap()),
                names: names.iter().map(|name| name.to_string()).collect(),
            },
            data_dir: DATA_DIR.into(),
        })
    }

    #[test]
    fn serves_by_default() {
        assert_eq!(parse_args(&[]), serve(None, &[]));
        assert_eq!(parse_args(&["serve"]), serve(None, &[]));
        assert_eq!(default_listen(), "0.0.0.0:8443".parse().unwrap());
    }

    #[test]
    fn takes_a_listen_address_and_names() {
        assert_eq!(
            parse_args(&["--listen", "192.168.1.20:443"]),
            serve(Some("192.168.1.20:443"), &[])
        );
        assert_eq!(
            parse_args(&[
                "serve",
                "--listen=[::]:9000",
                "--name",
                "Gate.Home",
                "--name=pi.lan"
            ]),
            serve(Some("[::]:9000"), &["gate.home", "pi.lan"])
        );
        for bad in ["--name=-x", "--name=a_b", "--name=10.0.0.1", "--name=a..b"] {
            assert!(
                parse_args(&[bad]).unwrap_err().contains("not a host name"),
                "{bad}"
            );
        }
    }

    #[test]
    fn setup_url_and_totp_reset() {
        assert_eq!(
            parse_args(&["setup-url", "--listen", "10.0.0.2:8443"]),
            Ok(Command::SetupUrl {
                lan: LanOptions {
                    listen: Some("10.0.0.2:8443".parse().unwrap()),
                    names: vec![],
                },
                data_dir: DATA_DIR.into(),
            })
        );
        assert_eq!(
            parse_args(&["totp", "reset"]),
            Ok(Command::TotpReset {
                yes: false,
                data_dir: DATA_DIR.into(),
            })
        );
        assert_eq!(
            parse_args(&["totp", "reset", "--yes", "--data-dir", "/srv"]),
            Ok(Command::TotpReset {
                yes: true,
                data_dir: "/srv".into(),
            })
        );
        for bad in [
            &["totp"][..],
            &["totp", "show"],
            &["totp", "reset", "--listen", "0.0.0.0:1"],
            &["setup-url", "--yes"],
            &["--yes"],
            &["totp", "reset", "--yes=1"],
            &["remove-machines", "--name", "x"],
            &["remove-machines", "--yes=1"],
        ] {
            assert!(parse_args(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn remove_machines() {
        assert_eq!(
            parse_args(&["remove-machines"]),
            Ok(Command::RemoveMachines {
                yes: false,
                data_dir: DATA_DIR.into(),
            })
        );
        assert_eq!(
            parse_args(&["remove-machines", "--data-dir=/srv", "--yes"]),
            Ok(Command::RemoveMachines {
                yes: true,
                data_dir: "/srv".into(),
            })
        );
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
            match parse(args.iter().map(|arg| arg.to_string()), env, None) {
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
            Ok("/xdg/lan-c0d3r".into())
        );
        assert_eq!(
            data_dir(
                &[],
                &[
                    ("HOME", "/h"),
                    ("XDG_DATA_HOME", "relative"),
                    ("LAN_C0D3R_DATA_DIR", "/var/lib/lan-c0d3r")
                ]
            ),
            Ok("/var/lib/lan-c0d3r".into())
        );
        assert_eq!(
            data_dir(&[], &[("HOME", "/h"), ("XDG_DATA_HOME", "relative")]),
            Ok("/h/.local/share/lan-c0d3r".into()),
            "relative XDG_DATA_HOME is ignored"
        );
        assert!(data_dir(&[], &[]).unwrap_err().contains("--data-dir"));

        // With the service installed, its directory comes before the user's.
        let installed = |args: &[&str], vars: &[(&str, &str)]| {
            let vars: Vec<(String, String)> = vars
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            let env =
                move |name: &str| vars.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone());
            let system = Path::new("/var/lib/lan-c0d3r");
            match parse(args.iter().map(|arg| arg.to_string()), env, Some(system)) {
                Ok(Command::SetupUrl { data_dir, .. }) => data_dir,
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(
            installed(&["setup-url"], &[("HOME", "/h"), ("XDG_DATA_HOME", "/xdg")]),
            PathBuf::from("/var/lib/lan-c0d3r")
        );
        assert_eq!(
            installed(&["setup-url"], &[]),
            PathBuf::from("/var/lib/lan-c0d3r")
        );
        assert_eq!(
            installed(&["setup-url"], &[("LAN_C0D3R_DATA_DIR", "/srv/lc")]),
            PathBuf::from("/srv/lc")
        );
        assert_eq!(
            installed(&["setup-url", "--data-dir", "/tmp/x"], &[]),
            PathBuf::from("/tmp/x")
        );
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
    fn verify_release_takes_a_canonical_version() {
        assert_eq!(
            parse_args(&["verify-release", "1.2.3"]),
            Ok(Command::VerifyRelease("1.2.3".into()))
        );
        for args in [
            &["verify-release"][..],
            &["verify-release", "v1.2.3"],
            &["verify-release", "1.2.3", "extra"],
        ] {
            assert!(parse_args(args).is_err());
        }
    }

    #[test]
    fn version_and_help() {
        assert_eq!(parse_args(&["--version"]), Ok(Command::Version));
        assert_eq!(parse_args(&["-V"]), Ok(Command::Version));
        assert_eq!(parse_args(&["serve", "-h"]), Ok(Command::Help));
    }
}
