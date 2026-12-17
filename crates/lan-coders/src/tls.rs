//! HTTPS on the LAN listener (STACK.md, security invariant 1): a self-signed
//! ECDSA P-256 certificate kept in the data directory, TLS 1.3 only.
//!
//! The certificate is made the first time `serve` or `setup-url` needs it.
//! Browsers warn about it, since no authority signed it; its fingerprint,
//! printed by `lan-coders setup-url`, is what to compare. lan-coders renews a
//! certificate it made when it nears its end or the gateway's names change;
//! a certificate put there by hand is used as it is.

use std::io;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rustls::ServerConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, mpsc};
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;

use crate::db::{Db, DbError};

pub const CERT_FILE: &str = "tls-cert.pem";
pub const KEY_FILE: &str = "tls-key.pem";
/// 825 days: the longest Apple's platforms accept for any server
/// certificate, even one the user chose to trust.
const VALIDITY_DAYS: i64 = 825;
/// A certificate lan-coders made is renewed when it has less than this left.
const RENEW_BEFORE: i64 = 60 * 24 * 3600;
/// A client that has not finished its handshake by then is dropped.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Handshakes in progress at once; further connections wait to be accepted.
const MAX_HANDSHAKES: usize = 64;

#[derive(Debug)]
pub enum TlsError {
    Io(PathBuf, io::Error),
    Pem(PathBuf, String),
    Generate(rcgen::Error),
    Config(rustls::Error),
    Db(DbError),
}

impl std::fmt::Display for TlsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TlsError::Io(path, error) => write!(f, "{}: {error}", path.display()),
            TlsError::Pem(path, error) => write!(f, "{}: {error}", path.display()),
            TlsError::Generate(error) => write!(f, "making the certificate: {error}"),
            TlsError::Config(error) => write!(f, "TLS: {error}"),
            TlsError::Db(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for TlsError {}

impl From<DbError> for TlsError {
    fn from(error: DbError) -> Self {
        TlsError::Db(error)
    }
}

/// The LAN listener's certificate and key.
pub struct ServerCert {
    pub cert: CertificateDer<'static>,
    pub key: PrivateKeyDer<'static>,
    /// SHA-256 of the certificate, as browsers show it.
    pub fingerprint: String,
}

/// What lan-coders remembers of a certificate it made.
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Made {
    fingerprint: String,
    not_after: i64,
    names: Vec<String>,
}

/// `AA:BB:...`, the SHA-256 of a DER certificate.
pub fn fingerprint(der: &[u8]) -> String {
    Sha256::digest(der)
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// The certificate in `data_dir`, made for `names` and `addresses` if there
/// is none. With `may_renew` (`serve` only: a running server keeps the
/// certificate it loaded), also renewed if it is due.
pub async fn load_or_create(
    db: &Db,
    data_dir: &Path,
    names: &[String],
    addresses: &[IpAddr],
    now: i64,
    may_renew: bool,
) -> Result<ServerCert, TlsError> {
    let cert_path = data_dir.join(CERT_FILE);
    let key_path = data_dir.join(KEY_FILE);
    let made: Option<Made> = db
        .setting("tls_cert")
        .await?
        .and_then(|value| serde_json::from_str(&value).ok());
    if cert_path.exists() && key_path.exists() {
        let loaded = load(&cert_path, &key_path)?;
        let renew = match &made {
            _ if !may_renew => None,
            Some(made) if made.fingerprint == loaded.fingerprint => {
                if made.not_after - now < RENEW_BEFORE {
                    Some("it nears its end")
                } else if made.names != names {
                    Some("the gateway's names changed")
                } else {
                    None
                }
            }
            // Not one lan-coders made: used as it is.
            _ => None,
        };
        let Some(reason) = renew else {
            return Ok(loaded);
        };
        tracing::warn!(
            reason,
            old = loaded.fingerprint,
            "renewing the LAN certificate: browsers will warn about the new one, and a \
             setup link printed before shows the old fingerprint"
        );
    }
    let (cert, made) = create(&cert_path, &key_path, names, addresses, now)?;
    db.set_setting(
        "tls_cert",
        serde_json::to_string(&made).expect("plain data"),
    )
    .await?;
    tracing::info!(fingerprint = cert.fingerprint, "LAN certificate made");
    Ok(cert)
}

fn load(cert_path: &Path, key_path: &Path) -> Result<ServerCert, TlsError> {
    let cert = CertificateDer::from_pem_file(cert_path)
        .map_err(|error| TlsError::Pem(cert_path.into(), error.to_string()))?;
    let key = PrivateKeyDer::from_pem_file(key_path)
        .map_err(|error| TlsError::Pem(key_path.into(), error.to_string()))?;
    Ok(ServerCert {
        fingerprint: fingerprint(&cert),
        cert,
        key,
    })
}

fn create(
    cert_path: &Path,
    key_path: &Path,
    names: &[String],
    addresses: &[IpAddr],
    now: i64,
) -> Result<(ServerCert, Made), TlsError> {
    let mut alt_names: Vec<String> = names.to_vec();
    alt_names.extend(addresses.iter().map(IpAddr::to_string));
    let mut params = rcgen::CertificateParams::new(alt_names).map_err(TlsError::Generate)?;
    let mut subject = rcgen::DistinguishedName::new();
    subject.push(
        rcgen::DnType::CommonName,
        format!(
            "lan-coders on {}",
            names.first().map_or("the gateway", String::as_str)
        ),
    );
    params.distinguished_name = subject;
    // A day early, for clocks that run behind.
    let not_before = now - 24 * 3600;
    let not_after = now + VALIDITY_DAYS * 24 * 3600;
    // rcgen takes days, at midnight UTC.
    let (year, month, day) = civil_date(not_before);
    params.not_before = rcgen::date_time_ymd(year, month, day);
    let (year, month, day) = civil_date(not_after);
    params.not_after = rcgen::date_time_ymd(year, month, day);
    params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
    let mut serial = [0u8; 16];
    getrandom::fill(&mut serial).expect("the OS random number generator");
    serial[0] &= 0x7f;
    params.serial_number = Some(rcgen::SerialNumber::from_slice(&serial));
    let key =
        rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).map_err(TlsError::Generate)?;
    let cert = params.self_signed(&key).map_err(TlsError::Generate)?;
    // The key first, so a certificate on disk always has its key.
    write_private(key_path, key.serialize_pem().as_bytes())?;
    write_private(cert_path, cert.pem().as_bytes())?;
    let loaded = load(cert_path, key_path)?;
    let made = Made {
        fingerprint: loaded.fingerprint.clone(),
        not_after,
        names: names.to_vec(),
    };
    Ok((loaded, made))
}

/// Year, month and day of a Unix time (Howard Hinnant's `civil_from_days`).
fn civil_date(unix: i64) -> (i32, u8, u8) {
    let days = unix.div_euclid(86400) + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_index + 2) / 5 + 1) as u8;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    } as u8;
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year as i32, month, day)
}

/// Writes a file only its owner can read, replacing any earlier one.
fn write_private(path: &Path, contents: &[u8]) -> Result<(), TlsError> {
    let error = |error| TlsError::Io(path.into(), error);
    let temporary = path.with_extension("tmp");
    let _ = std::fs::remove_file(&temporary);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&temporary).map_err(error)?;
    io::Write::write_all(&mut file, contents).map_err(error)?;
    file.sync_all().map_err(error)?;
    std::fs::rename(&temporary, path).map_err(error)
}

/// TLS 1.3 only, HTTP/1.1, on ring.
pub fn server_config(cert: &ServerCert) -> Result<Arc<ServerConfig>, TlsError> {
    // rustls deprecates its ring provider for lacking post-quantum key
    // exchange (X25519MLKEM768 needs aws-lc-rs, which russh also avoids: it
    // is harder to cross-compile and larger). Record 2026-12-17.m5-access.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(TlsError::Config)?
        .with_no_client_auth()
        .with_single_cert(vec![cert.cert.clone()], cert.key.clone_key())
        .map_err(TlsError::Config)?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

/// A TCP listener whose connections come out of a TLS handshake. Each
/// handshake runs on its own task, so a slow client holds up no one else.
pub struct TlsListener {
    incoming: mpsc::Receiver<(TlsStream<TcpStream>, SocketAddr)>,
    local: SocketAddr,
    acceptor: JoinHandle<()>,
}

impl TlsListener {
    pub fn new(listener: TcpListener, config: Arc<ServerConfig>) -> io::Result<Self> {
        let local = listener.local_addr()?;
        let (sender, incoming) = mpsc::channel(MAX_HANDSHAKES);
        let acceptor = tokio::spawn(accept(listener, TlsAcceptor::from(config), sender));
        Ok(TlsListener {
            incoming,
            local,
            acceptor,
        })
    }
}

impl Drop for TlsListener {
    fn drop(&mut self) {
        self.acceptor.abort();
    }
}

async fn accept(
    listener: TcpListener,
    acceptor: TlsAcceptor,
    sender: mpsc::Sender<(TlsStream<TcpStream>, SocketAddr)>,
) {
    let handshakes = Arc::new(Semaphore::new(MAX_HANDSHAKES));
    loop {
        let permit = Arc::clone(&handshakes)
            .acquire_owned()
            .await
            .expect("never closed");
        let (stream, peer) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(error) => {
                // Such as running out of file descriptors: wait, as axum does.
                tracing::warn!(%error, "accepting a connection failed");
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
        };
        let _ = stream.set_nodelay(true);
        let acceptor = acceptor.clone();
        let sender = sender.clone();
        tokio::spawn(async move {
            match tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(stream)).await {
                Ok(Ok(stream)) => {
                    drop(permit);
                    let _ = sender.send((stream, peer)).await;
                }
                // Browsers that do not trust the certificate yet end up here.
                Ok(Err(error)) => tracing::debug!(%peer, %error, "TLS handshake failed"),
                Err(_) => tracing::debug!(%peer, "TLS handshake timed out"),
            }
        });
    }
}

impl axum::serve::Listener for TlsListener {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.incoming.recv().await {
            Some(accepted) => accepted,
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        Ok(self.local)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_dates() {
        assert_eq!(civil_date(0), (1970, 1, 1));
        assert_eq!(civil_date(951_782_400), (2000, 2, 29));
        assert_eq!(civil_date(1_798_675_200), (2026, 12, 31));
        assert_eq!(civil_date(1_798_761_599), (2026, 12, 31));
        assert_eq!(civil_date(1_798_761_600), (2027, 1, 1));
        assert_eq!(civil_date(-1), (1969, 12, 31));
    }

    #[tokio::test]
    async fn certificates_are_made_once_and_renewed_when_due() {
        let dir = std::env::temp_dir().join(format!("lan-coders-tls-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::open_in_memory().unwrap();
        let names = vec![
            "pi".to_string(),
            "pi.local".to_string(),
            "localhost".to_string(),
        ];
        let addresses = ["192.168.1.20".parse().unwrap()];
        let now = 1_800_000_000;

        let first = load_or_create(&db, &dir, &names, &addresses, now, true)
            .await
            .unwrap();
        assert_eq!(first.fingerprint.len(), 32 * 3 - 1);
        #[cfg(unix)]
        for file in [CERT_FILE, KEY_FILE] {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(file))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "{file}");
        }
        server_config(&first).unwrap();

        // Kept while it is good and the names are the same.
        let again = load_or_create(&db, &dir, &names, &addresses, now + 3600, true)
            .await
            .unwrap();
        assert_eq!(again.fingerprint, first.fingerprint);
        // Renewed when the names change, or the end nears.
        let renamed = ["pi2".to_string()];
        let kept = load_or_create(&db, &dir, &renamed, &addresses, now, false)
            .await
            .unwrap();
        assert_eq!(
            kept.fingerprint, first.fingerprint,
            "setup-url renews nothing"
        );
        let other = load_or_create(&db, &dir, &renamed, &addresses, now, true)
            .await
            .unwrap();
        assert_ne!(other.fingerprint, first.fingerprint);
        let late = now + (VALIDITY_DAYS - 59) * 24 * 3600;
        let renewed = load_or_create(&db, &dir, &renamed, &addresses, late, true)
            .await
            .unwrap();
        assert_ne!(renewed.fingerprint, other.fingerprint);

        // One put there by hand is kept as it is.
        let fresh = Db::open_in_memory().unwrap();
        let kept = load_or_create(&fresh, &dir, &names, &addresses, late * 2, true)
            .await
            .unwrap();
        assert_eq!(kept.fingerprint, renewed.fingerprint);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
