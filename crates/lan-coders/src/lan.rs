//! The LAN listener's settings: where it listens, the names it answers to,
//! and the setup links that point at it.
//!
//! `serve` stores the address and the `--name` values it runs with, so that
//! `lan-coders setup-url`, run by hand later, prints links that work.

use std::net::{IpAddr, SocketAddr};

use crate::cli::{LanOptions, default_listen};
use crate::db::{Db, DbError};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lan {
    /// In lower case, without `.local`.
    pub hostname: String,
    pub listen: SocketAddr,
    /// Names given with `--name`.
    pub extra_names: Vec<String>,
}

impl Lan {
    /// `serve`: the options given, or the defaults.
    pub fn from_options(hostname: String, options: LanOptions) -> Self {
        Lan {
            hostname,
            listen: options.listen.unwrap_or_else(default_listen),
            extra_names: options.names,
        }
    }

    /// `setup-url`: the options given, else what `serve` stored, else the
    /// defaults.
    pub async fn from_options_or_stored(
        db: &Db,
        hostname: String,
        options: LanOptions,
    ) -> Result<Self, DbError> {
        let listen = match options.listen {
            Some(listen) => listen,
            None => db
                .setting("lan_listen")
                .await?
                .and_then(|value| value.parse().ok())
                .unwrap_or_else(default_listen),
        };
        let extra_names = if options.names.is_empty() {
            db.setting("lan_names")
                .await?
                .and_then(|value| serde_json::from_str(&value).ok())
                .unwrap_or_default()
        } else {
            options.names
        };
        Ok(Lan {
            hostname,
            listen,
            extra_names,
        })
    }

    /// Remembers this listener for `setup-url`.
    pub async fn store(&self, db: &Db) -> Result<(), DbError> {
        db.set_setting("lan_listen", self.listen.to_string())
            .await?;
        db.set_setting(
            "lan_names",
            serde_json::to_string(&self.extra_names).expect("plain data"),
        )
        .await
    }

    /// The names the Host check accepts (besides any IP address).
    pub fn names(&self) -> Vec<String> {
        let mut names = vec![self.hostname.clone(), format!("{}.local", self.hostname)];
        for name in &self.extra_names {
            if !names.contains(name) {
                names.push(name.clone());
            }
        }
        names
    }

    /// The DNS names the certificate covers.
    pub fn cert_names(&self) -> Vec<String> {
        let mut names = self.names();
        names.push("localhost".into());
        names
    }

    /// Links to the setup page with `token`: by `<hostname>.local`, then by
    /// address. The token is in the fragment, which browsers do not send.
    pub fn setup_links(&self, token: &str, addresses: &[IpAddr]) -> Vec<String> {
        let ip = self.listen.ip();
        let mut hosts = Vec::new();
        if ip.is_loopback() {
            hosts.push(host_of(ip));
        } else {
            hosts.push(format!("{}.local", self.hostname));
            let address = if ip.is_unspecified() {
                addresses
                    .iter()
                    .find(|address| address.is_ipv4() && !address.is_loopback())
                    .copied()
            } else {
                Some(ip)
            };
            hosts.extend(address.map(host_of));
        }
        let port = match self.listen.port() {
            443 => String::new(),
            port => format!(":{port}"),
        };
        hosts
            .into_iter()
            .map(|host| format!("https://{host}{port}/#/setup/{token}"))
            .collect()
    }
}

fn host_of(address: IpAddr) -> String {
    match address {
        IpAddr::V4(address) => address.to_string(),
        IpAddr::V6(address) => format!("[{address}]"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lan(listen: &str, extra: &[&str]) -> Lan {
        Lan {
            hostname: "pi".into(),
            listen: listen.parse().unwrap(),
            extra_names: extra.iter().map(|name| name.to_string()).collect(),
        }
    }

    #[test]
    fn names_and_certificate_names() {
        let lan = lan("0.0.0.0:8443", &["gate.home", "pi.local"]);
        assert_eq!(lan.names(), ["pi", "pi.local", "gate.home"]);
        assert_eq!(
            lan.cert_names(),
            ["pi", "pi.local", "gate.home", "localhost"]
        );
    }

    #[test]
    fn setup_links_use_the_local_name_and_an_address() {
        let addresses: Vec<IpAddr> = vec![
            "127.0.0.1".parse().unwrap(),
            "fe80::1".parse().unwrap(),
            "192.168.1.20".parse().unwrap(),
        ];
        assert_eq!(
            lan("0.0.0.0:8443", &[]).setup_links("ab", &addresses),
            [
                "https://pi.local:8443/#/setup/ab",
                "https://192.168.1.20:8443/#/setup/ab"
            ]
        );
        assert_eq!(
            lan("10.0.0.5:443", &[]).setup_links("ab", &addresses),
            ["https://pi.local/#/setup/ab", "https://10.0.0.5/#/setup/ab"]
        );
        assert_eq!(
            lan("[::1]:8443", &[]).setup_links("ab", &addresses),
            ["https://[::1]:8443/#/setup/ab"]
        );
        assert_eq!(
            lan("0.0.0.0:8443", &[]).setup_links("ab", &[]),
            ["https://pi.local:8443/#/setup/ab"]
        );
    }

    #[tokio::test]
    async fn setup_url_reads_what_serve_stored() {
        let db = Db::open_in_memory().unwrap();
        let none = LanOptions::default();
        let read = Lan::from_options_or_stored(&db, "pi".into(), none)
            .await
            .unwrap();
        assert_eq!(read, lan("0.0.0.0:8443", &[]));
        lan("10.0.0.5:9443", &["gate.home"])
            .store(&db)
            .await
            .unwrap();
        let read = Lan::from_options_or_stored(&db, "pi".into(), LanOptions::default())
            .await
            .unwrap();
        assert_eq!(read, lan("10.0.0.5:9443", &["gate.home"]));
        let given = LanOptions {
            listen: Some("10.0.0.6:1".parse().unwrap()),
            names: vec!["other".into()],
        };
        let read = Lan::from_options_or_stored(&db, "pi".into(), given)
            .await
            .unwrap();
        assert_eq!(read, lan("10.0.0.6:1", &["other"]));
    }
}
