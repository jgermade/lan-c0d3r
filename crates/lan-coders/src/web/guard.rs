//! Checks every request before it reaches a handler (STACK.md, security
//! invariants 7 and 8):
//!
//! - **Host**: only names this server answers to, so a DNS-rebinding page
//!   (an attacker's name that resolves to the gateway) gets nothing.
//! - **Origin**: anything that can change state (every method but GET and
//!   HEAD, and WebSocket upgrades) must come from this server's own origin,
//!   so another site cannot make the browser act on the user's behalf.
//!
//! Until the LAN and tunnel listeners land (M5), the server only listens on
//! loopback: the allowed names are `localhost` and loopback addresses, on any
//! port (an SSH port forward may use another one).

use std::net::IpAddr;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::Response;

use super::static_files::CACHE_NONE;

#[derive(Clone, Debug)]
pub struct AccessPolicy {
    scheme: &'static str,
}

impl AccessPolicy {
    /// For a server that listens on loopback over plain HTTP.
    pub fn loopback() -> Self {
        AccessPolicy { scheme: "http" }
    }

    /// Whether `host` (a Host header value) names this server.
    fn allows_host(&self, host: &str) -> bool {
        let Some(name) = host_name(host) else {
            return false;
        };
        name.eq_ignore_ascii_case("localhost")
            || name
                .trim_start_matches('[')
                .trim_end_matches(']')
                .parse::<IpAddr>()
                .is_ok_and(|address| address.is_loopback())
    }

    /// Decides on a request: `Err` holds why it is refused.
    pub fn check(&self, method: &Method, headers: &HeaderMap) -> Result<(), &'static str> {
        let host = headers
            .get(header::HOST)
            .and_then(|host| host.to_str().ok())
            .ok_or("missing Host header")?;
        if !self.allows_host(host) {
            return Err("this server does not answer to that host name");
        }
        let changes_state =
            !matches!(*method, Method::GET | Method::HEAD) || headers.contains_key(header::UPGRADE);
        if changes_state {
            let origin = headers
                .get(header::ORIGIN)
                .and_then(|origin| origin.to_str().ok())
                .ok_or("missing Origin header")?;
            if !self.is_own_origin(origin, host) {
                return Err("cross-origin request refused");
            }
        }
        Ok(())
    }

    /// The origin of a page served under `host`: same scheme, same host
    /// (Host and Origin both omit the default port).
    fn is_own_origin(&self, origin: &str, host: &str) -> bool {
        origin
            .strip_prefix(self.scheme)
            .and_then(|rest| rest.strip_prefix("://"))
            .is_some_and(|origin_host| origin_host.eq_ignore_ascii_case(host))
    }
}

/// The name in a Host header value: `name`, `name:port`, `[v6]` or
/// `[v6]:port`. `None` if it is malformed.
fn host_name(host: &str) -> Option<&str> {
    let (name, port) = if host.starts_with('[') {
        let end = host.find(']')?;
        (&host[..=end], &host[end + 1..])
    } else {
        match host.rsplit_once(':') {
            Some((name, _)) => (name, &host[name.len()..]),
            None => (host, ""),
        }
    };
    let port_ok = port.is_empty()
        || port
            .strip_prefix(':')
            .is_some_and(|port| !port.is_empty() && port.parse::<u16>().is_ok());
    (!name.is_empty() && port_ok).then_some(name)
}

pub async fn middleware(
    State(policy): State<AccessPolicy>,
    request: Request,
    next: Next,
) -> Response {
    match policy.check(request.method(), request.headers()) {
        Ok(()) => next.run(request).await,
        Err(reason) => {
            tracing::warn!(
                method = %request.method(),
                path = request.uri().path(),
                host = ?request.headers().get(header::HOST),
                origin = ?request.headers().get(header::ORIGIN),
                reason,
                "request refused"
            );
            forbidden(request.uri().path(), reason)
        }
    }
}

fn forbidden(path: &str, reason: &str) -> Response {
    let (content_type, body) = if path == "/api" || path.starts_with("/api/") {
        (
            "application/json",
            serde_json::json!({ "error": reason }).to_string(),
        )
    } else {
        (
            "text/plain; charset=utf-8",
            format!("403 Forbidden: {reason}\n"),
        )
    };
    Response::builder()
        .status(StatusCode::FORBIDDEN)
        .header(header::CONTENT_TYPE, HeaderValue::from_static(content_type))
        .header(header::CACHE_CONTROL, HeaderValue::from_static(CACHE_NONE))
        .body(Body::from(body))
        .expect("static response parts")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in pairs {
            headers.insert(*name, value.parse().unwrap());
        }
        headers
    }

    fn check(method: Method, pairs: &[(&'static str, &str)]) -> Result<(), &'static str> {
        AccessPolicy::loopback().check(&method, &headers(pairs))
    }

    #[test]
    fn loopback_names_on_any_port() {
        for host in [
            "127.0.0.1:8080",
            "localhost:9000",
            "LOCALHOST",
            "[::1]:8080",
            "[::1]",
            "127.0.0.2:1",
        ] {
            assert_eq!(check(Method::GET, &[("host", host)]), Ok(()), "{host}");
        }
    }

    #[test]
    fn other_names_are_refused() {
        for host in [
            "evil.example:8080",
            "192.168.1.10:8080",
            "localhost.evil.example",
            "127.0.0.1.nip.io",
            "[::2]:8080",
            "localhost:",
            "localhost:99999",
            "localhost:80:80",
            "",
        ] {
            assert!(check(Method::GET, &[("host", host)]).is_err(), "{host}");
        }
        assert_eq!(check(Method::GET, &[]), Err("missing Host header"));
    }

    #[test]
    fn state_changes_need_the_own_origin() {
        let host = ("host", "127.0.0.1:8080");
        for method in [
            Method::POST,
            Method::PUT,
            Method::DELETE,
            Method::PATCH,
            Method::OPTIONS,
        ] {
            assert_eq!(
                check(method.clone(), &[host]),
                Err("missing Origin header"),
                "{method}"
            );
            assert_eq!(
                check(method.clone(), &[host, ("origin", "http://127.0.0.1:8080")]),
                Ok(())
            );
            for origin in [
                "http://evil.example",
                "https://127.0.0.1:8080",
                "http://localhost:8080",
                "http://127.0.0.1:8081",
                "null",
            ] {
                assert_eq!(
                    check(method.clone(), &[host, ("origin", origin)]),
                    Err("cross-origin request refused"),
                    "{method} from {origin}"
                );
            }
        }
    }

    #[test]
    fn reads_do_not_need_an_origin_but_upgrades_do() {
        let host = ("host", "localhost:8080");
        assert_eq!(
            check(Method::GET, &[host, ("origin", "http://evil.example")]),
            Ok(())
        );
        assert_eq!(
            check(Method::GET, &[host, ("upgrade", "websocket")]),
            Err("missing Origin header")
        );
        assert_eq!(
            check(
                Method::GET,
                &[
                    host,
                    ("upgrade", "websocket"),
                    ("origin", "http://localhost:8080")
                ]
            ),
            Ok(())
        );
    }

    #[test]
    fn host_names_are_parsed_strictly() {
        assert_eq!(host_name("a:1"), Some("a"));
        assert_eq!(host_name("a"), Some("a"));
        assert_eq!(host_name("[::1]:1"), Some("[::1]"));
        assert_eq!(host_name("[::1]x"), None);
        assert_eq!(host_name(":80"), None);
    }
}
