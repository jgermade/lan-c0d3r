//! Command-line arguments.

use std::net::SocketAddr;

pub const DEFAULT_LISTEN: &str = "127.0.0.1:8080";

pub const USAGE: &str = "\
Usage: lan-coders [serve] [--listen ADDRESS]
       lan-coders --version | --help

Commands:
  serve               Run the web server (the default)

Options:
  --listen ADDRESS    Address and port to listen on [default: 127.0.0.1:8080].
                      Loopback only until access control lands (milestone M5).
  -V, --version       Print the version
  -h, --help          Print this help

Environment:
  LAN_CODERS_LOG      Log level: error, warn, info (default), debug or trace";

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Serve { listen: SocketAddr },
    Version,
    Help,
}

/// Parses the arguments that follow the program name.
pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Command, String> {
    let mut args = args.into_iter().peekable();
    if args.peek().map(String::as_str) == Some("serve") {
        args.next();
    }
    let mut listen = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-V" | "--version" => return Ok(Command::Version),
            "-h" | "--help" => return Ok(Command::Help),
            "--listen" => {
                let value = args.next().ok_or("--listen needs an address")?;
                listen = Some(parse_listen(&value)?);
            }
            _ => match arg.strip_prefix("--listen=") {
                Some(value) => listen = Some(parse_listen(value)?),
                None => return Err(format!("unexpected argument: {arg}")),
            },
        }
    }
    let listen = match listen {
        Some(listen) => listen,
        None => parse_listen(DEFAULT_LISTEN)?,
    };
    Ok(Command::Serve { listen })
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

    fn parse_args(args: &[&str]) -> Result<Command, String> {
        parse(args.iter().map(|arg| arg.to_string()))
    }

    fn serve_on(address: &str) -> Result<Command, String> {
        Ok(Command::Serve {
            listen: address.parse().unwrap(),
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
    }

    #[test]
    fn version_and_help() {
        assert_eq!(parse_args(&["--version"]), Ok(Command::Version));
        assert_eq!(parse_args(&["-V"]), Ok(Command::Version));
        assert_eq!(parse_args(&["serve", "-h"]), Ok(Command::Help));
    }
}
