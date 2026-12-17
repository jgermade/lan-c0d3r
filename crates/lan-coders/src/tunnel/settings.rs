//! The tunnel's settings and key pairs, and the checks on what the user
//! types for them.
//!
//! One tunnel at most: a subdomain of an intergate (or another
//! sish-compatible) server, reached over SSH with a key pair of its own
//! (STACK.md, security invariant 10). Its private keys stay in the database,
//! like the machines' keys, and nothing here prints them.

use std::fmt;
use std::net::IpAddr;

use rusqlite::{Connection, OptionalExtension, params};
use russh::keys::ssh_key::LineEnding;
use russh::keys::{PrivateKey, PublicKey};
use serde::{Deserialize, Serialize};

use crate::db::{Db, DbError, unix_now};
use crate::keys::{fingerprint, generate, openssh_public};
use crate::net::is_dns_name;

/// The kind of tunnel server.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Its SSH endpoint and host key come from its dashboard's
    /// `/client.json`, over HTTPS.
    Intergate,
    /// Any other sish-compatible server: the user gives its address and
    /// confirms its host key's fingerprint.
    Sish,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Kind::Intergate => "intergate",
            Kind::Sish => "sish",
        }
    }

    fn parse(text: &str) -> Result<Self, DbError> {
        match text {
            "intergate" => Ok(Kind::Intergate),
            "sish" => Ok(Kind::Sish),
            other => Err(DbError::Corrupt(format!("tunnel kind {other:?}"))),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Settings {
    pub kind: Kind,
    /// intergate only: its dashboard, as an origin (`https://gate.example.com`).
    pub dashboard: Option<String>,
    pub server_host: String,
    pub server_port: u16,
    /// The server's host key, as `SHA256:…`: any other is refused.
    pub host_key: String,
    /// Tunnels are `<subdomain>.<domain>`.
    pub domain: String,
    pub subdomain: String,
    pub updated_at: i64,
}

impl Settings {
    /// The name browsers use for the tunnel: the only Host it answers to.
    pub fn public_host(&self) -> String {
        format!("{}.{}", self.subdomain, self.domain)
    }

    pub fn url(&self) -> String {
        format!("https://{}", self.public_host())
    }

    /// `host:port`, as typed and as shown.
    pub fn server(&self) -> String {
        join_host_port(&self.server_host, self.server_port)
    }
}

pub fn join_host_port(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// What is wrong with a value the user typed, and which field it was.
#[derive(Debug, PartialEq, Eq)]
pub struct Invalid {
    pub field: &'static str,
    pub message: String,
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.field, self.message)
    }
}

impl std::error::Error for Invalid {}

fn invalid(field: &'static str, message: impl Into<String>) -> Invalid {
    Invalid {
        field,
        message: message.into(),
    }
}

/// A subdomain: one DNS label, in lower case.
pub fn subdomain(text: &str) -> Result<String, Invalid> {
    let name = text.trim().to_ascii_lowercase();
    if name.is_empty() || name.contains('.') || !is_dns_name(&name) {
        return Err(invalid(
            "subdomain",
            "use one name of letters, digits and dashes, such as lan-coders",
        ));
    }
    Ok(name)
}

/// The tunnel server's domain: tunnels are its subdomains.
pub fn domain(text: &str) -> Result<String, Invalid> {
    let name = text.trim().trim_end_matches('.').to_ascii_lowercase();
    if !name.contains('.') || !is_dns_name(&name) {
        return Err(invalid(
            "domain",
            "use a domain name, such as gate.example.com",
        ));
    }
    Ok(name)
}

/// An SSH endpoint, `host:port` (`[v6]:port` for an IPv6 address).
pub fn server(text: &str) -> Result<(String, u16), Invalid> {
    let text = text.trim();
    let bad = || invalid("server", "use host:port, such as gate.example.com:2222");
    let (host, port) = match text.strip_prefix('[') {
        Some(rest) => {
            let (host, port) = rest.split_once("]:").ok_or_else(bad)?;
            host.parse::<std::net::Ipv6Addr>().map_err(|_| bad())?;
            (host.to_string(), port)
        }
        None => {
            let (host, port) = text.rsplit_once(':').ok_or_else(bad)?;
            let host = host.to_ascii_lowercase();
            if host.contains(':') || !(host.parse::<IpAddr>().is_ok() || is_dns_name(&host)) {
                return Err(bad());
            }
            (host, port)
        }
    };
    let port: u16 = port.parse().map_err(|_| bad())?;
    if port == 0 {
        return Err(bad());
    }
    Ok((host, port))
}

/// A host key fingerprint as OpenSSH and intergate write it: `SHA256:` and
/// 43 characters of unpadded base64.
pub fn host_key_fingerprint(text: &str) -> Result<String, Invalid> {
    let text = text.trim();
    let well_formed = text.strip_prefix("SHA256:").is_some_and(|digest| {
        digest.len() == 43
            && digest
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'+' || byte == b'/')
    });
    if !well_formed {
        return Err(invalid(
            "host_key",
            "use the key's SHA-256 fingerprint, as ssh-keygen -l shows it (SHA256:…)",
        ));
    }
    Ok(text.to_string())
}

/// An intergate dashboard, as an HTTPS origin. `gate.example.com` means
/// `https://gate.example.com`, as in intergate's own client.
pub fn dashboard(text: &str) -> Result<String, Invalid> {
    let text = text.trim();
    let bad = |message: &str| invalid("dashboard", message);
    let with_scheme = if text.contains("://") {
        text.to_string()
    } else {
        format!("https://{text}")
    };
    let url = reqwest::Url::parse(&with_scheme)
        .map_err(|_| bad("use the dashboard's address, such as gate.example.com"))?;
    if url.scheme() != "https" {
        return Err(bad("the dashboard must use https"));
    }
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !matches!(url.path(), "" | "/")
        || url.host_str().is_none_or(str::is_empty)
    {
        return Err(bad(
            "use only the dashboard's address, such as gate.example.com",
        ));
    }
    Ok(url.origin().ascii_serialization())
}

/// One of the tunnel's key pairs: the one in use, or the next one during a
/// rotation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum KeyRole {
    Active,
    Next,
}

impl KeyRole {
    fn as_str(self) -> &'static str {
        match self {
            KeyRole::Active => "active",
            KeyRole::Next => "next",
        }
    }
}

#[derive(Clone)]
pub struct TunnelKey {
    pub role: KeyRole,
    pub private: PrivateKey,
    pub public: PublicKey,
    pub created_at: i64,
    /// When the tunnel server first accepted it.
    pub verified_at: Option<i64>,
}

impl TunnelKey {
    /// `ssh-ed25519 AAAA… lan-coders`, the line to add to the subdomain.
    pub fn public_line(&self) -> String {
        format!("{} lan-coders", openssh_public(&self.public))
    }

    pub fn fingerprint(&self) -> String {
        fingerprint(&self.public)
    }
}

/// Never prints the private key.
impl fmt::Debug for TunnelKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TunnelKey")
            .field("role", &self.role)
            .field("public", &self.fingerprint())
            .field("verified_at", &self.verified_at)
            .finish_non_exhaustive()
    }
}

fn load_settings(connection: &Connection) -> Result<Option<Settings>, DbError> {
    let row = connection
        .query_row(
            "SELECT kind, dashboard, server_host, server_port, host_key, domain, subdomain, \
             updated_at FROM tunnel WHERE id = 1",
            [],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, i64>(7)?,
                ))
            },
        )
        .optional()?;
    let Some((kind, dashboard, server_host, port, host_key, domain, subdomain, updated_at)) = row
    else {
        return Ok(None);
    };
    Ok(Some(Settings {
        kind: Kind::parse(&kind)?,
        dashboard,
        server_host,
        server_port: u16::try_from(port)
            .map_err(|_| DbError::Corrupt(format!("tunnel port {port}")))?,
        host_key,
        domain,
        subdomain,
        updated_at,
    }))
}

fn load_key(connection: &Connection, role: KeyRole) -> Result<Option<TunnelKey>, DbError> {
    let row = connection
        .query_row(
            "SELECT private_key, created_at, verified_at FROM tunnel_keys WHERE role = ?1",
            [role.as_str()],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                ))
            },
        )
        .optional()?;
    let Some((private, created_at, verified_at)) = row else {
        return Ok(None);
    };
    let private = PrivateKey::from_openssh(&private).map_err(|error| {
        DbError::Corrupt(format!("the tunnel's {} key: {error}", role.as_str()))
    })?;
    Ok(Some(TunnelKey {
        role,
        public: private.public_key().clone(),
        private,
        created_at,
        verified_at,
    }))
}

fn store_key(connection: &Connection, role: KeyRole, key: &PrivateKey) -> Result<(), DbError> {
    let private = key
        .to_openssh(LineEnding::LF)
        .map_err(|error| DbError::Corrupt(format!("encoding a key: {error}")))?;
    connection.execute(
        "INSERT INTO tunnel_keys (role, private_key, public_key, created_at) VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT (role) DO UPDATE SET private_key = excluded.private_key, \
         public_key = excluded.public_key, created_at = excluded.created_at, verified_at = NULL",
        params![
            role.as_str(),
            private.as_str(),
            openssh_public(key.public_key()),
            unix_now()
        ],
    )?;
    Ok(())
}

impl Db {
    pub async fn tunnel_settings(&self) -> Result<Option<Settings>, DbError> {
        self.call(|connection| load_settings(connection)).await
    }

    pub async fn save_tunnel_settings(&self, settings: Settings) -> Result<(), DbError> {
        self.call(move |connection| {
            connection.execute(
                "INSERT INTO tunnel (id, kind, dashboard, server_host, server_port, host_key, \
                 domain, subdomain, updated_at) VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
                 ON CONFLICT (id) DO UPDATE SET kind = excluded.kind, \
                 dashboard = excluded.dashboard, server_host = excluded.server_host, \
                 server_port = excluded.server_port, host_key = excluded.host_key, \
                 domain = excluded.domain, subdomain = excluded.subdomain, \
                 updated_at = excluded.updated_at",
                params![
                    settings.kind.as_str(),
                    settings.dashboard,
                    settings.server_host,
                    settings.server_port,
                    settings.host_key,
                    settings.domain,
                    settings.subdomain,
                    settings.updated_at,
                ],
            )?;
            Ok(())
        })
        .await
    }

    /// Forgets the tunnel's settings. Its key pairs stay: adding the tunnel
    /// back does not need the key added to the server again.
    pub async fn delete_tunnel_settings(&self) -> Result<(), DbError> {
        self.call(|connection| {
            connection.execute("DELETE FROM tunnel", [])?;
            Ok(())
        })
        .await
    }

    pub async fn tunnel_key(&self, role: KeyRole) -> Result<Option<TunnelKey>, DbError> {
        self.call(move |connection| load_key(connection, role))
            .await
    }

    /// The key pair in use, made on first use.
    pub async fn ensure_tunnel_key(&self) -> Result<TunnelKey, DbError> {
        self.call(|connection| {
            if let Some(key) = load_key(connection, KeyRole::Active)? {
                return Ok(key);
            }
            store_key(connection, KeyRole::Active, &generate())?;
            load_key(connection, KeyRole::Active)?
                .ok_or_else(|| DbError::Corrupt("the tunnel key just stored".into()))
        })
        .await
    }

    /// A new next key pair, replacing any earlier one that was never used.
    pub async fn create_next_tunnel_key(&self) -> Result<TunnelKey, DbError> {
        self.call(|connection| {
            store_key(connection, KeyRole::Next, &generate())?;
            load_key(connection, KeyRole::Next)?
                .ok_or_else(|| DbError::Corrupt("the tunnel key just stored".into()))
        })
        .await
    }

    /// The next key, which the server just accepted, becomes the one in use.
    pub async fn promote_next_tunnel_key(&self) -> Result<(), DbError> {
        self.call(|connection| {
            let transaction = connection.transaction()?;
            if load_key(&transaction, KeyRole::Next)?.is_none() {
                return Ok(());
            }
            transaction.execute("DELETE FROM tunnel_keys WHERE role = 'active'", [])?;
            transaction.execute(
                "UPDATE tunnel_keys SET role = 'active', verified_at = ?1 WHERE role = 'next'",
                [unix_now()],
            )?;
            transaction.commit()?;
            Ok(())
        })
        .await
    }

    pub async fn discard_next_tunnel_key(&self) -> Result<(), DbError> {
        self.call(|connection| {
            connection.execute("DELETE FROM tunnel_keys WHERE role = 'next'", [])?;
            Ok(())
        })
        .await
    }

    /// Records that the server accepted the key in use (once).
    pub async fn mark_tunnel_key_verified(&self) -> Result<(), DbError> {
        self.call(|connection| {
            connection.execute(
                "UPDATE tunnel_keys SET verified_at = ?1 WHERE role = 'active' AND verified_at IS NULL",
                [unix_now()],
            )?;
            Ok(())
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subdomains_are_one_label() {
        assert_eq!(subdomain(" Lan-Coders ").unwrap(), "lan-coders");
        for bad in ["", "a.b", "-a", "a-", "a_b", "á", &"a".repeat(64)] {
            assert_eq!(subdomain(bad).unwrap_err().field, "subdomain", "{bad:?}");
        }
    }

    #[test]
    fn domains_need_a_dot() {
        assert_eq!(domain("Gate.Example.com.").unwrap(), "gate.example.com");
        for bad in [
            "",
            "localhost",
            "gate..com",
            "gate example.com",
            "https://gate.com",
        ] {
            assert!(domain(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn servers_are_host_and_port() {
        assert_eq!(
            server("Gate.Example.com:2222").unwrap(),
            ("gate.example.com".into(), 2222)
        );
        assert_eq!(server("10.0.0.2:22").unwrap(), ("10.0.0.2".into(), 22));
        assert_eq!(server("[::1]:2222").unwrap(), ("::1".into(), 2222));
        for bad in [
            "gate.example.com",
            "gate:0",
            "gate:99999",
            ":22",
            "a b:22",
            "::1:22",
            "[x]:22",
        ] {
            assert!(server(bad).is_err(), "{bad:?}");
        }
        assert_eq!(join_host_port("::1", 2222), "[::1]:2222");
        assert_eq!(join_host_port("gate", 22), "gate:22");
    }

    #[test]
    fn fingerprints_are_openssh_sha256() {
        let good = format!("SHA256:{}", "A".repeat(43));
        assert_eq!(host_key_fingerprint(&good).unwrap(), good);
        for bad in [
            "",
            "MD5:aa",
            &format!("SHA256:{}", "A".repeat(42)),
            &format!("SHA256:{}=", "A".repeat(43)),
            &format!("sha256:{}", "A".repeat(43)),
        ] {
            assert!(host_key_fingerprint(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn dashboards_are_https_origins() {
        assert_eq!(
            dashboard("gate.example.com").unwrap(),
            "https://gate.example.com"
        );
        assert_eq!(
            dashboard("https://Gate.Example.com:8443/").unwrap(),
            "https://gate.example.com:8443"
        );
        for bad in [
            "http://gate.example.com",
            "https://user@gate.example.com",
            "https://gate.example.com/admin",
            "https://gate.example.com/?x=1",
            "",
            "https://",
        ] {
            assert_eq!(dashboard(bad).unwrap_err().field, "dashboard", "{bad:?}");
        }
    }

    fn settings() -> Settings {
        Settings {
            kind: Kind::Intergate,
            dashboard: Some("https://gate.example.com".into()),
            server_host: "gate.example.com".into(),
            server_port: 2222,
            host_key: format!("SHA256:{}", "A".repeat(43)),
            domain: "gate.example.com".into(),
            subdomain: "lan".into(),
            updated_at: 7,
        }
    }

    #[test]
    fn the_public_name_is_the_subdomain_of_the_domain() {
        assert_eq!(settings().public_host(), "lan.gate.example.com");
        assert_eq!(settings().url(), "https://lan.gate.example.com");
        assert_eq!(settings().server(), "gate.example.com:2222");
    }

    #[tokio::test]
    async fn settings_are_stored_and_forgotten() {
        let db = Db::open_in_memory().unwrap();
        assert_eq!(db.tunnel_settings().await.unwrap(), None);
        db.save_tunnel_settings(settings()).await.unwrap();
        assert_eq!(db.tunnel_settings().await.unwrap(), Some(settings()));
        let mut changed = settings();
        changed.kind = Kind::Sish;
        changed.dashboard = None;
        changed.subdomain = "other".into();
        db.save_tunnel_settings(changed.clone()).await.unwrap();
        assert_eq!(db.tunnel_settings().await.unwrap(), Some(changed));
        db.delete_tunnel_settings().await.unwrap();
        assert_eq!(db.tunnel_settings().await.unwrap(), None);
    }

    #[tokio::test]
    async fn keys_rotate_through_next() {
        let db = Db::open_in_memory().unwrap();
        let first = db.ensure_tunnel_key().await.unwrap();
        assert_eq!(first.role, KeyRole::Active);
        assert_eq!(db.ensure_tunnel_key().await.unwrap().public, first.public);
        assert!(first.public_line().starts_with("ssh-ed25519 "));
        assert!(first.public_line().ends_with(" lan-coders"));
        assert!(!format!("{first:?}").contains("PRIVATE"));

        // Promoting with no next key changes nothing.
        db.promote_next_tunnel_key().await.unwrap();
        assert_eq!(db.ensure_tunnel_key().await.unwrap().public, first.public);

        let next = db.create_next_tunnel_key().await.unwrap();
        assert_ne!(next.public, first.public);
        db.discard_next_tunnel_key().await.unwrap();
        assert!(db.tunnel_key(KeyRole::Next).await.unwrap().is_none());

        let next = db.create_next_tunnel_key().await.unwrap();
        db.promote_next_tunnel_key().await.unwrap();
        let active = db.tunnel_key(KeyRole::Active).await.unwrap().unwrap();
        assert_eq!(active.public, next.public);
        assert!(active.verified_at.is_some());
        assert!(db.tunnel_key(KeyRole::Next).await.unwrap().is_none());
    }
}
