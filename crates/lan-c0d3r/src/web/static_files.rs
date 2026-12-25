//! Serving the embedded UI, with HTTP caching done properly.
//!
//! - Files under `/assets/` have content hashes in their names (Vite), so they
//!   are `immutable` for a year. Everything else is `no-cache`: the browser
//!   revalidates with `If-None-Match` and usually gets a 304.
//! - Each encoding (brotli, gzip, identity) is its own representation, with its
//!   own ETag, and responses say `Vary: Accept-Encoding`.
//! - Page routes (no file extension) fall back to `index.html`; a missing file
//!   is a 404, never `index.html`, so HTML is never cached as a script.

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Method, Response, StatusCode, header};

use super::assets::{Asset, Assets};

/// The policy for HTML (STACK.md, Content Security Policy). jq79 runs with
/// `safeEval`, so scripts need neither `'unsafe-eval'` nor `'unsafe-inline'`.
/// Styles allow inline: components and libraries use `<style>` elements and
/// `style` attributes (approved in M3). `connect-src 'self'` covers the terminal's
/// same-origin WebSocket. On a configured Intergate tunnel only, add the
/// exact validated dashboard renewal path, never a wildcard or LAN-supplied host.
pub const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; script-src 'self'; \
style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; \
object-src 'none'; base-uri 'none'; form-action 'self' https://github.com; frame-ancestors 'none'";

/// The same parent HTTPS origin is validated independently by the browser UI.
/// Do not extend CSP for a LAN listener, another sish provider, or a stale
/// tunnel host that no longer matches the persisted configuration.
pub(super) fn intergate_renew_endpoint(
    settings: &crate::tunnel::settings::Settings,
    headers: &HeaderMap,
) -> Option<String> {
    use crate::tunnel::settings::{Kind, dashboard};
    if settings.kind != Kind::Intergate {
        return None;
    }
    let dashboard = reqwest::Url::parse(&dashboard(settings.dashboard.as_deref()?).ok()?).ok()?;
    let host = headers.get(header::HOST)?.to_str().ok()?;
    let current = reqwest::Url::parse(&format!("https://{host}")).ok()?;
    if !current.username().is_empty()
        || current.password().is_some()
        || current.path() != "/"
        || current.query().is_some()
        || current.fragment().is_some()
    {
        return None;
    }
    let current_host = current.host_str()?;
    if !current_host.eq_ignore_ascii_case(&settings.public_host())
        || current_host.split_once('.')?.1 != dashboard.host_str()?
        || current.port() != dashboard.port()
        || !dashboard.host_str()?.contains('.')
    {
        return None;
    }
    Some(format!(
        "{}/__intergate/renew",
        dashboard.origin().ascii_serialization()
    ))
}

fn content_security_policy(renew_endpoint: Option<&str>) -> HeaderValue {
    if let Some(endpoint) = renew_endpoint {
        let policy = CONTENT_SECURITY_POLICY.replace(
            "connect-src 'self';",
            &format!("connect-src 'self' {endpoint};"),
        );
        if let Ok(value) = HeaderValue::from_str(&policy) {
            return value;
        }
    }
    HeaderValue::from_static(CONTENT_SECURITY_POLICY)
}

pub const CACHE_IMMUTABLE: &str = "public, max-age=31536000, immutable";
pub const CACHE_REVALIDATE: &str = "no-cache";
pub const CACHE_NONE: &str = "no-store";

/// The content codings the server can send, in its order of preference.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    Brotli,
    Gzip,
    Identity,
}

impl Encoding {
    fn header_value(self) -> Option<&'static str> {
        match self {
            Encoding::Brotli => Some("br"),
            Encoding::Gzip => Some("gzip"),
            Encoding::Identity => None,
        }
    }

    fn etag_suffix(self) -> &'static str {
        match self {
            Encoding::Brotli => "-br",
            Encoding::Gzip => "-gz",
            Encoding::Identity => "",
        }
    }
}

/// Answers a request for the embedded UI.
pub fn serve(assets: &Assets, method: &Method, path: &str, headers: &HeaderMap) -> Response<Body> {
    serve_with_renew_endpoint(assets, method, path, headers, None)
}

pub(super) fn serve_with_renew_endpoint(
    assets: &Assets,
    method: &Method,
    path: &str,
    headers: &HeaderMap,
    renew_endpoint: Option<&str>,
) -> Response<Body> {
    if method != Method::GET && method != Method::HEAD {
        return Response::builder()
            .status(StatusCode::METHOD_NOT_ALLOWED)
            .header(header::ALLOW, "GET, HEAD")
            .header(header::CACHE_CONTROL, CACHE_NONE)
            .body(Body::empty())
            .unwrap();
    }
    let Some(asset) = resolve(assets, path) else {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
            .header(header::CACHE_CONTROL, CACHE_NONE)
            .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
            .body(Body::from("Not found\n"))
            .unwrap();
    };

    let accept_encoding = headers
        .get_all(header::ACCEPT_ENCODING)
        .iter()
        .filter_map(|value| value.to_str().ok());
    let encoding = negotiate(accept_encoding, asset.br.is_some(), asset.gzip.is_some());
    let body: &'static [u8] = match encoding {
        Encoding::Brotli => asset.br.unwrap_or(asset.identity),
        Encoding::Gzip => asset.gzip.unwrap_or(asset.identity),
        Encoding::Identity => asset.identity,
    };
    let etag = format!("\"{}{}\"", asset.etag, encoding.etag_suffix());

    let mut response = Response::builder()
        .header(header::ETAG, &etag)
        .header(header::CACHE_CONTROL, cache_control(asset))
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    if asset.br.is_some() || asset.gzip.is_some() {
        response = response.header(header::VARY, "Accept-Encoding");
    }

    if asset.content_type.starts_with("text/html") {
        response = response
            .header(
                header::CONTENT_SECURITY_POLICY,
                content_security_policy(renew_endpoint),
            )
            .header(
                header::REFERRER_POLICY,
                HeaderValue::from_static("no-referrer"),
            );
    }

    let if_none_match = headers.get_all(header::IF_NONE_MATCH);
    if if_none_match
        .iter()
        .filter_map(|value| value.to_str().ok())
        .any(|value| matches_if_none_match(value, &etag))
    {
        return response
            .status(StatusCode::NOT_MODIFIED)
            .body(Body::empty())
            .unwrap();
    }

    response = response
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, asset.content_type)
        .header(header::CONTENT_LENGTH, body.len());
    if let Some(coding) = encoding.header_value() {
        response = response.header(header::CONTENT_ENCODING, coding);
    }
    let body = if method == Method::HEAD {
        Body::empty()
    } else {
        Body::from(body)
    };
    response.body(body).unwrap()
}

/// The asset a path names: the file itself, or `index.html` for `/` and for
/// page routes.
pub fn resolve(assets: &Assets, path: &str) -> Option<&'static Asset> {
    if path == "/" {
        return assets.get("/index.html");
    }
    if let Some(asset) = assets.get(path) {
        return Some(asset);
    }
    if is_page_route(path) {
        return assets.get("/index.html");
    }
    None
}

/// A path the single-page app may route: not an asset, not the API, and with
/// no file extension in its last segment.
fn is_page_route(path: &str) -> bool {
    let last_segment = path.rsplit('/').next().unwrap_or("");
    path.starts_with('/')
        && !path.starts_with("/assets/")
        && path != "/api"
        && !path.starts_with("/api/")
        && !last_segment.contains('.')
}

fn cache_control(asset: &Asset) -> &'static str {
    if asset.path.starts_with("/assets/") {
        CACHE_IMMUTABLE
    } else {
        CACHE_REVALIDATE
    }
}

/// Chooses a content coding from `Accept-Encoding` values (RFC 9110, 12.5.3):
/// the highest `q` among the variants available, ties going to the server's
/// order (brotli, gzip, identity). Without the header, identity.
pub fn negotiate<'a>(
    accept_encoding: impl Iterator<Item = &'a str>,
    has_br: bool,
    has_gzip: bool,
) -> Encoding {
    let (mut br, mut gzip, mut identity, mut any) = (None, None, None, None);
    for element in accept_encoding.flat_map(|value| value.split(',')) {
        let mut parts = element.split(';');
        let coding = parts.next().unwrap_or("").trim().to_ascii_lowercase();
        if coding.is_empty() {
            continue;
        }
        let mut q = Some(1.0_f32);
        for param in parts {
            let param = param.trim();
            if let Some(value) = param
                .strip_prefix("q=")
                .or_else(|| param.strip_prefix("Q="))
            {
                q = value
                    .trim()
                    .parse::<f32>()
                    .ok()
                    .filter(|q| (0.0..=1.0).contains(q));
            }
        }
        let Some(q) = q else {
            continue; // an invalid weight: ignore the element
        };
        match coding.as_str() {
            "br" => br = Some(q),
            "gzip" | "x-gzip" => gzip = Some(q),
            "identity" => identity = Some(q),
            "*" => any = Some(q),
            _ => {}
        }
    }

    // Identity is acceptable unless excluded, but when the header doesn't name
    // it (or `*`) it must not outrank a coding the client did ask for: it gets
    // the smallest weight the syntax allows.
    const UNLISTED_IDENTITY: f32 = 0.001;
    let weight = |explicit: Option<f32>, default: f32| explicit.or(any).unwrap_or(default);
    let candidates = [
        (Encoding::Brotli, has_br, weight(br, 0.0)),
        (Encoding::Gzip, has_gzip, weight(gzip, 0.0)),
        (
            Encoding::Identity,
            true,
            weight(identity, UNLISTED_IDENTITY),
        ),
    ];
    let mut best = Encoding::Identity;
    let mut best_q = 0.0;
    for (encoding, available, q) in candidates {
        if available && q > best_q {
            best = encoding;
            best_q = q;
        }
    }
    best
}

/// Whether one `If-None-Match` value matches `etag` (quoted), with the weak
/// comparison RFC 9110 asks for (13.1.2). A malformed value matches nothing.
pub fn matches_if_none_match(value: &str, etag: &str) -> bool {
    if value.trim() == "*" {
        return true;
    }
    let mut rest = value;
    loop {
        rest = rest.trim_start_matches([',', ' ', '\t']);
        if rest.is_empty() {
            return false;
        }
        let tag = rest.strip_prefix("W/").unwrap_or(rest);
        let Some(inner) = tag.strip_prefix('"') else {
            return false;
        };
        let Some(end) = inner.find('"') else {
            return false;
        };
        if &tag[..end + 2] == etag {
            return true;
        }
        rest = &inner[end + 1..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static TABLE: &[Asset] = &[
        Asset {
            path: "/assets/app-1a2b.js",
            content_type: "text/javascript; charset=utf-8",
            etag: "aaaa",
            identity: b"console.log(1)",
            br: Some(b"BR"),
            gzip: Some(b"GZ"),
        },
        Asset {
            path: "/favicon.svg",
            content_type: "image/svg+xml",
            etag: "ffff",
            identity: b"<svg/>",
            br: None,
            gzip: None,
        },
        Asset {
            path: "/index.html",
            content_type: "text/html; charset=utf-8",
            etag: "1111",
            identity: b"<!doctype html>",
            br: None,
            gzip: None,
        },
    ];

    fn assets() -> Assets {
        Assets::new(TABLE)
    }

    #[test]
    fn resolves_files_pages_and_misses() {
        let assets = assets();
        let path = |p: &str| resolve(&assets, p).map(|asset| asset.path);
        assert_eq!(path("/"), Some("/index.html"));
        assert_eq!(path("/index.html"), Some("/index.html"));
        assert_eq!(path("/favicon.svg"), Some("/favicon.svg"));
        assert_eq!(path("/machines"), Some("/index.html"));
        assert_eq!(path("/machines/mac-mini-1/"), Some("/index.html"));
        assert_eq!(path("/assets/missing-0000.js"), None);
        assert_eq!(path("/assets/folder"), None);
        assert_eq!(path("/robots.txt"), None);
        assert_eq!(path("/api"), None);
        assert_eq!(path("/api/unknown"), None);
    }

    fn pick(header: &[&str], has_br: bool, has_gzip: bool) -> Encoding {
        negotiate(header.iter().copied(), has_br, has_gzip)
    }

    #[test]
    fn negotiates_the_best_available_encoding() {
        use Encoding::*;
        assert_eq!(pick(&[], true, true), Identity);
        assert_eq!(pick(&["gzip, deflate, br, zstd"], true, true), Brotli);
        assert_eq!(pick(&["gzip, deflate, br"], false, true), Gzip);
        assert_eq!(pick(&["gzip"], false, false), Identity);
        assert_eq!(pick(&["br;q=0.5, gzip;q=0.8"], true, true), Gzip);
        assert_eq!(pick(&["br;q=0.5, gzip;q=0.8"], false, false), Identity);
        assert_eq!(
            pick(&["gzip;q=0.5, identity"], true, true),
            Identity,
            "listed identity"
        );
        assert_eq!(pick(&["br;q=0, gzip"], true, true), Gzip);
        assert_eq!(pick(&["BR"], true, true), Brotli);
        assert_eq!(pick(&["x-gzip"], true, true), Gzip);
        assert_eq!(pick(&["*"], true, true), Brotli);
        assert_eq!(pick(&["*;q=0.1, identity"], true, true), Identity);
        assert_eq!(pick(&["identity;q=0, *;q=0"], true, true), Identity);
        assert_eq!(
            pick(&["gzip;q=2"], true, true),
            Identity,
            "invalid weights are ignored"
        );
        assert_eq!(pick(&["gzip;q=abc, br"], true, true), Brotli);
        assert_eq!(
            pick(&["gzip", "br"], true, true),
            Brotli,
            "several header lines"
        );
    }

    #[test]
    fn if_none_match_uses_weak_comparison() {
        let etag = "\"aaaa-br\"";
        assert!(matches_if_none_match("\"aaaa-br\"", etag));
        assert!(matches_if_none_match("W/\"aaaa-br\"", etag));
        assert!(matches_if_none_match("\"x\", \"aaaa-br\"", etag));
        assert!(matches_if_none_match("\"x\",W/\"aaaa-br\"", etag));
        assert!(matches_if_none_match(" * ", etag));
        assert!(
            matches_if_none_match("\"a,b\", \"aaaa-br\"", etag),
            "commas inside tags"
        );
        assert!(!matches_if_none_match("\"aaaa\"", etag), "another encoding");
        assert!(!matches_if_none_match("\"aaaa-br", etag), "unterminated");
        assert!(!matches_if_none_match("aaaa-br", etag), "unquoted");
        assert!(!matches_if_none_match("", etag));
    }

    fn get(path: &str, headers: &[(&str, &str)]) -> Response<Body> {
        let mut map = HeaderMap::new();
        for (name, value) in headers {
            map.append(
                header::HeaderName::from_bytes(name.as_bytes()).unwrap(),
                HeaderValue::from_str(value).unwrap(),
            );
        }
        serve(&assets(), &Method::GET, path, &map)
    }

    fn header(response: &Response<Body>, name: header::HeaderName) -> Option<&str> {
        response
            .headers()
            .get(name)
            .map(|value| value.to_str().unwrap())
    }

    #[test]
    fn hashed_assets_are_immutable_and_vary_by_encoding() {
        let response = get("/assets/app-1a2b.js", &[("accept-encoding", "gzip, br")]);
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            header(&response, header::CACHE_CONTROL),
            Some(CACHE_IMMUTABLE)
        );
        assert_eq!(header(&response, header::CONTENT_ENCODING), Some("br"));
        assert_eq!(header(&response, header::ETAG), Some("\"aaaa-br\""));
        assert_eq!(header(&response, header::VARY), Some("Accept-Encoding"));
        assert_eq!(header(&response, header::CONTENT_LENGTH), Some("2"));
        assert_eq!(header(&response, header::CONTENT_SECURITY_POLICY), None);
    }

    #[test]
    fn html_revalidates_and_carries_the_security_headers() {
        let response = get("/", &[]);
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            header(&response, header::CACHE_CONTROL),
            Some(CACHE_REVALIDATE)
        );
        assert_eq!(header(&response, header::ETAG), Some("\"1111\""));
        assert_eq!(
            header(&response, header::VARY),
            None,
            "no variants, no Vary"
        );
        assert_eq!(header(&response, header::CONTENT_ENCODING), None);
        assert_eq!(
            header(&response, header::CONTENT_SECURITY_POLICY),
            Some(CONTENT_SECURITY_POLICY)
        );
        assert_eq!(
            header(&response, header::X_CONTENT_TYPE_OPTIONS),
            Some("nosniff")
        );
        assert_eq!(
            header(&response, header::REFERRER_POLICY),
            Some("no-referrer")
        );
    }

    #[test]
    fn intergate_renew_csp_is_only_the_configured_parent_path() {
        use crate::tunnel::settings::{Kind, Settings};
        let mut settings = Settings {
            kind: Kind::Intergate,
            dashboard: Some("https://gate.example.com".into()),
            server_host: "gate.example.com".into(),
            server_port: 2222,
            host_key: "SHA256:fixture".into(),
            domain: "gate.example.com".into(),
            subdomain: "coder".into(),
            updated_at: 1,
        };
        let mut headers = HeaderMap::new();
        headers.insert(
            header::HOST,
            HeaderValue::from_static("coder.gate.example.com"),
        );
        let endpoint = intergate_renew_endpoint(&settings, &headers).unwrap();
        assert_eq!(endpoint, "https://gate.example.com/__intergate/renew");
        for method in [Method::GET, Method::HEAD] {
            let response =
                serve_with_renew_endpoint(&assets(), &method, "/", &headers, Some(&endpoint));
            let policy = header(&response, header::CONTENT_SECURITY_POLICY).unwrap();
            assert!(
                policy.contains("connect-src 'self' https://gate.example.com/__intergate/renew;")
            );
            assert!(policy.contains("script-src 'self';"));
            assert!(policy.contains("frame-ancestors 'none'"));
        }
        headers.insert(header::IF_NONE_MATCH, HeaderValue::from_static("\"1111\""));
        let response =
            serve_with_renew_endpoint(&assets(), &Method::GET, "/", &headers, Some(&endpoint));
        assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
        assert!(
            header(&response, header::CONTENT_SECURITY_POLICY)
                .unwrap()
                .contains(&endpoint)
        );
        headers.insert(
            header::HOST,
            HeaderValue::from_static("unrelated.example.com"),
        );
        assert!(intergate_renew_endpoint(&settings, &headers).is_none());
        headers.insert(
            header::HOST,
            HeaderValue::from_static("coder.gate.example.com"),
        );
        settings.dashboard = Some("https://unrelated.example.com".into());
        assert!(intergate_renew_endpoint(&settings, &headers).is_none());
        settings.dashboard = Some("https://gate.example.com".into());
        settings.kind = Kind::Sish;
        assert!(intergate_renew_endpoint(&settings, &headers).is_none());
    }

    #[test]
    fn a_matching_etag_gets_a_304_with_its_validators() {
        let response = get("/index.html", &[("if-none-match", "\"1111\"")]);
        assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(header(&response, header::ETAG), Some("\"1111\""));
        assert_eq!(
            header(&response, header::CACHE_CONTROL),
            Some(CACHE_REVALIDATE)
        );
        assert_eq!(header(&response, header::CONTENT_LENGTH), None);

        let response = get(
            "/assets/app-1a2b.js",
            &[
                ("accept-encoding", "gzip"),
                ("if-none-match", "\"aaaa-br\""),
            ],
        );
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "the brotli ETag does not validate the gzip representation"
        );
        assert_eq!(header(&response, header::ETAG), Some("\"aaaa-gz\""));
    }

    #[test]
    fn misses_and_other_methods() {
        let response = get("/assets/missing-0000.js", &[]);
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(header(&response, header::CACHE_CONTROL), Some(CACHE_NONE));

        let response = serve(&assets(), &Method::POST, "/", &HeaderMap::new());
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(header(&response, header::ALLOW), Some("GET, HEAD"));
    }

    #[test]
    fn head_has_the_headers_of_get() {
        let response = serve(&assets(), &Method::HEAD, "/favicon.svg", &HeaderMap::new());
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(header(&response, header::CONTENT_LENGTH), Some("6"));
        assert_eq!(
            header(&response, header::CONTENT_TYPE),
            Some("image/svg+xml")
        );
        assert_eq!(header(&response, header::ETAG), Some("\"ffff\""));
    }
}
