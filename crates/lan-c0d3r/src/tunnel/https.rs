//! The gateway's own HTTPS requests: an intergate dashboard's `/client.json`,
//! and the tunnel self-check (STACK.md, security invariants 6 and 10).
//!
//! Certificates are checked against the operating system's trusted roots,
//! with rustls on ring, as everywhere else. Requests go straight out (no
//! proxy from the environment), follow no redirects, carry no cookies and
//! give up after a while.

use std::time::Duration;

use reqwest::{Client, StatusCode, redirect};
use serde::{Deserialize, Serialize};

use super::settings::{self, Invalid};

const TIMEOUT: Duration = Duration::from_secs(15);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// More than any `/client.json`: intergate itself reads at most 64 KiB.
const MAX_BODY: usize = 64 << 10;

/// What an intergate dashboard says about its server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct GateInfo {
    pub dashboard: String,
    pub server_host: String,
    pub server_port: u16,
    /// `SHA256:…`
    pub host_key: String,
    pub domain: String,
    pub version: String,
}

#[derive(Deserialize)]
struct ClientJson {
    server: String,
    host_key: String,
    domain: String,
    #[serde(default)]
    dashboard: String,
    #[serde(default)]
    version: String,
}

#[derive(Debug)]
pub enum DiscoverError {
    /// The address the user typed.
    Invalid(Invalid),
    /// No answer, or no valid certificate.
    Unreachable(String),
    /// An answer, but not an intergate's.
    NotIntergate(String),
}

impl std::fmt::Display for DiscoverError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DiscoverError::Invalid(invalid) => invalid.fmt(f),
            DiscoverError::Unreachable(message) | DiscoverError::NotIntergate(message) => {
                f.write_str(message)
            }
        }
    }
}

impl std::error::Error for DiscoverError {}

#[derive(Clone)]
pub struct Https {
    pub(crate) client: Client,
}

impl Https {
    /// Trusts what the operating system trusts.
    pub fn new() -> Self {
        Self::build(Client::builder())
    }

    /// Trusts only `roots` (DER certificates), and finds `names` at the
    /// given addresses: for tests.
    pub fn trusting(roots: &[Vec<u8>], names: &[(&str, std::net::SocketAddr)]) -> Self {
        let certificates = roots
            .iter()
            .map(|der| reqwest::Certificate::from_der(der).expect("a DER certificate"));
        let mut builder = Client::builder().tls_certs_only(certificates);
        for (name, address) in names {
            builder = builder.resolve(name, *address);
        }
        Self::build(builder)
    }

    fn build(builder: reqwest::ClientBuilder) -> Self {
        install_crypto_provider();
        let client = builder
            .https_only(true)
            .redirect(redirect::Policy::none())
            .no_proxy()
            .timeout(TIMEOUT)
            .connect_timeout(CONNECT_TIMEOUT)
            .user_agent(concat!("lan-c0d3r/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("an HTTPS client");
        Https { client }
    }

    /// Asks the intergate dashboard at `dashboard` (as the user typed it)
    /// where its SSH endpoint is and which host key it has.
    pub async fn client_json(&self, dashboard: &str) -> Result<GateInfo, DiscoverError> {
        let origin = settings::dashboard(dashboard).map_err(DiscoverError::Invalid)?;
        let host = origin.trim_start_matches("https://").to_string();
        let not_intergate = || {
            DiscoverError::NotIntergate(format!(
                "{host} does not look like an intergate dashboard (no valid /client.json)"
            ))
        };
        let response = self
            .client
            .get(format!("{origin}/client.json"))
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(|error| DiscoverError::Unreachable(describe(&host, &error)))?;
        if response.status() != StatusCode::OK {
            return Err(not_intergate());
        }
        let body = read_limited(response).await.map_err(|_| not_intergate())?;
        let json: ClientJson = serde_json::from_slice(&body).map_err(|_| not_intergate())?;
        let (server_host, server_port) =
            settings::server(&json.server).map_err(|_| not_intergate())?;
        let host_key =
            settings::host_key_fingerprint(&json.host_key).map_err(|_| not_intergate())?;
        let domain = settings::domain(&json.domain).map_err(|_| not_intergate())?;
        // The dashboard's own idea of its address: tunnels use its scheme.
        if !json.dashboard.is_empty() && !json.dashboard.starts_with("https://") {
            return Err(DiscoverError::NotIntergate(format!(
                "{host} serves its tunnels over plain HTTP: lan-c0d3r needs HTTPS"
            )));
        }
        Ok(GateInfo {
            dashboard: origin,
            server_host,
            server_port,
            host_key,
            domain,
            version: json
                .version
                .chars()
                .filter(|c| !c.is_control())
                .take(40)
                .collect(),
        })
    }

    /// Requests `url` as a stranger would (no cookies), and gives the status
    /// it answered with.
    pub async fn probe(&self, url: &str) -> Result<u16, String> {
        let host = reqwest::Url::parse(url)
            .ok()
            .and_then(|url| url.host_str().map(str::to_string))
            .unwrap_or_default();
        let response = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|error| describe(&host, &error))?;
        Ok(response.status().as_u16())
    }
}

impl Default for Https {
    fn default() -> Self {
        Self::new()
    }
}

/// reqwest with `rustls-no-provider` takes the process's default rustls
/// provider: ring, as for the LAN listener.
pub(crate) fn install_crypto_provider() {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        // ring has no post-quantum key exchange: record 2026-12-17.m5-access.
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        // Another thread may have installed one first: either is ring.
        let _ = provider.install_default();
    }
}

async fn read_limited(mut response: reqwest::Response) -> Result<Vec<u8>, ()> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| ())? {
        if body.len() + chunk.len() > MAX_BODY {
            return Err(());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// A request error in a few words, with its cause (certificate, timeout…).
fn describe(host: &str, error: &reqwest::Error) -> String {
    let mut cause = String::new();
    let mut source = std::error::Error::source(error);
    while let Some(error) = source {
        cause = error.to_string();
        source = error.source();
    }
    let what = if error.is_timeout() {
        "timed out".to_string()
    } else if cause.is_empty() {
        error.to_string()
    } else {
        cause
    };
    format!("could not reach {host}: {what}")
}
