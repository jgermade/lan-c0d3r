//! The machine registry: validation and storage.
//!
//! Every field is checked against a strict pattern before it is stored, since
//! names, hosts and users end up in SSH sessions and remote commands
//! (STACK.md, security invariant 11).

use std::net::{IpAddr, Ipv4Addr};

use rusqlite::{OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

use crate::db::{Db, DbError, unix_now as now};
use crate::net::MacAddress;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerMethod {
    Wol,
    None,
}

impl PowerMethod {
    fn as_str(self) -> &'static str {
        match self {
            PowerMethod::Wol => "wol",
            PowerMethod::None => "none",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "wol" => Some(PowerMethod::Wol),
            "none" => Some(PowerMethod::None),
            _ => None,
        }
    }
}

/// A registered machine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Machine {
    pub id: i64,
    pub name: String,
    pub host: String,
    pub ssh_port: u16,
    pub ssh_user: String,
    #[serde(serialize_with = "serialize_mac")]
    pub mac: Option<MacAddress>,
    pub power_method: PowerMethod,
    pub wol_target: Option<Ipv4Addr>,
    pub wol_port: Option<u16>,
    pub color: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

fn serialize_mac<S: serde::Serializer>(
    mac: &Option<MacAddress>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match mac {
        Some(mac) => serializer.serialize_some(&mac.to_string()),
        None => serializer.serialize_none(),
    }
}

impl Machine {
    /// The machine's address when `host` is an IPv4 literal.
    pub fn ipv4(&self) -> Option<Ipv4Addr> {
        self.host.parse().ok()
    }
}

/// A machine as the API receives it, before validation. Loosely typed on
/// purpose, so that every mistake gets a message that names its field.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineInput {
    pub name: Option<String>,
    pub host: Option<String>,
    pub ssh_port: Option<i64>,
    pub ssh_user: Option<String>,
    pub mac: Option<String>,
    pub power_method: Option<String>,
    pub wol_target: Option<String>,
    pub wol_port: Option<i64>,
    pub color: Option<String>,
}

/// A validated machine, ready to store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineFields {
    pub name: String,
    pub host: String,
    pub ssh_port: u16,
    pub ssh_user: String,
    pub mac: Option<MacAddress>,
    pub power_method: PowerMethod,
    pub wol_target: Option<Ipv4Addr>,
    pub wol_port: Option<u16>,
    pub color: Option<String>,
}

/// A validation failure, tied to the field it is about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldError {
    pub field: &'static str,
    pub message: String,
}

fn field_error(field: &'static str, message: impl Into<String>) -> FieldError {
    FieldError {
        field,
        message: message.into(),
    }
}

/// An optional text field: absent, empty or blank all mean "not set".
fn optional(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn port(field: &'static str, value: Option<i64>) -> Result<Option<u16>, FieldError> {
    match value {
        None => Ok(None),
        Some(port) => u16::try_from(port)
            .ok()
            .filter(|port| *port > 0)
            .map(Some)
            .ok_or_else(|| field_error(field, "use a port from 1 to 65535")),
    }
}

impl MachineInput {
    pub fn validate(self) -> Result<MachineFields, FieldError> {
        let name = optional(self.name).ok_or_else(|| field_error("name", "a name is required"))?;
        if !is_valid_name(&name) {
            return Err(field_error(
                "name",
                "use 1 to 32 lowercase letters, digits and hyphens, not starting or ending \
                 with a hyphen",
            ));
        }

        let host =
            optional(self.host).ok_or_else(|| field_error("host", "an address is required"))?;
        let host = normalize_host(&host).ok_or_else(|| {
            field_error(
                "host",
                "use an IP address or a host name (such as 192.168.1.20)",
            )
        })?;

        let ssh_user = optional(self.ssh_user)
            .ok_or_else(|| field_error("ssh_user", "an SSH user is required"))?;
        if !is_valid_user(&ssh_user) {
            return Err(field_error(
                "ssh_user",
                "use up to 32 letters, digits, dots, hyphens and underscores, starting with a \
                 letter or an underscore",
            ));
        }

        let ssh_port = port("ssh_port", self.ssh_port)?.unwrap_or(22);

        let mac = match optional(self.mac) {
            None => None,
            Some(mac) => Some(
                mac.parse::<MacAddress>()
                    .map_err(|message| field_error("mac", message))?,
            ),
        };

        let power_method = match optional(self.power_method) {
            None => PowerMethod::Wol,
            Some(method) => PowerMethod::parse(&method)
                .ok_or_else(|| field_error("power_method", "use \"wol\" or \"none\""))?,
        };

        let wol_target = match optional(self.wol_target) {
            None => None,
            Some(target) => {
                let target: Ipv4Addr = target.parse().map_err(|_| {
                    field_error("wol_target", "use an IPv4 address (such as 192.168.1.255)")
                })?;
                if target.is_unspecified() || target.is_multicast() {
                    return Err(field_error(
                        "wol_target",
                        "use a broadcast or unicast IPv4 address",
                    ));
                }
                Some(target)
            }
        };
        let wol_port = port("wol_port", self.wol_port)?;
        let color = match optional(self.color) {
            None => None,
            Some(raw) => Some(
                normalize_color(&raw)
                    .ok_or_else(|| field_error("color", "use a hex color such as #6366f1"))?,
            ),
        };

        Ok(MachineFields {
            name,
            host,
            ssh_port,
            ssh_user,
            mac,
            power_method,
            wol_target,
            wol_port,
            color,
        })
    }
}

/// 1 to 32 of `[a-z0-9-]`, not starting or ending with `-`: safe in shells,
/// tmux, container names and `authorized_keys` comments.
pub fn is_valid_name(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.starts_with('-')
        && !name.ends_with('-')
}

/// A login name: `[A-Za-z_][A-Za-z0-9._-]{0,31}`.
pub fn is_valid_user(user: &str) -> bool {
    let mut bytes = user.bytes();
    matches!(bytes.next(), Some(first) if first.is_ascii_alphabetic() || first == b'_')
        && user.len() <= 32
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// An IP address (IPv6 with or without brackets), or a host name made of
/// RFC 1123 labels. Host names are lowercased. Nothing that starts with `-`,
/// so no value can ever read as a command-line option.
pub fn normalize_host(host: &str) -> Option<String> {
    let unbracketed = host
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(host);
    if let Ok(address) = unbracketed.parse::<IpAddr>() {
        return Some(address.to_string());
    }
    let host = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    let valid = (1..=253).contains(&host.len())
        && host.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        });
    valid.then_some(host)
}

#[derive(Debug)]
pub enum StoreError {
    Db(DbError),
    /// Another machine already has this name.
    NameTaken,
}

impl From<DbError> for StoreError {
    fn from(error: DbError) -> Self {
        StoreError::Db(error)
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        // No let chains: they need Rust 1.88 and the MSRV is 1.85.
        match &error {
            rusqlite::Error::SqliteFailure(failure, _)
                if failure.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE =>
            {
                StoreError::NameTaken
            }
            _ => StoreError::Db(DbError::Sqlite(error)),
        }
    }
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::Db(error) => error.fmt(f),
            StoreError::NameTaken => f.write_str("another machine already has this name"),
        }
    }
}

const COLUMNS: &str = "id, name, host, ssh_port, ssh_user, mac, power_method, wol_target, wol_port, \
                       color, created_at, updated_at";

fn normalize_color(value: &str) -> Option<String> {
    let hex = value.strip_prefix('#')?;
    (hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| format!("#{}", hex.to_ascii_lowercase()))
}

fn from_row(row: &Row<'_>) -> rusqlite::Result<Machine> {
    // Rows were validated on the way in; a value that no longer parses (edited
    // by hand) reads as unset rather than failing the whole list.
    let mac: Option<String> = row.get("mac")?;
    let wol_target: Option<String> = row.get("wol_target")?;
    let power_method: String = row.get("power_method")?;
    let color: Option<String> = row.get("color")?;
    Ok(Machine {
        id: row.get("id")?,
        name: row.get("name")?,
        host: row.get("host")?,
        ssh_port: row.get("ssh_port")?,
        ssh_user: row.get("ssh_user")?,
        mac: mac.and_then(|mac| mac.parse().ok()),
        power_method: PowerMethod::parse(&power_method).unwrap_or(PowerMethod::None),
        wol_target: wol_target.and_then(|target| target.parse().ok()),
        wol_port: row.get("wol_port")?,
        color: color.and_then(|c| normalize_color(&c)),
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

impl Db {
    pub async fn list_machines(&self) -> Result<Vec<Machine>, StoreError> {
        self.call(|connection| {
            let mut statement =
                connection.prepare(&format!("SELECT {COLUMNS} FROM machines ORDER BY name"))?;
            let machines = statement
                .query_map([], from_row)?
                .collect::<Result<_, _>>()?;
            Ok(machines)
        })
        .await
    }

    pub async fn get_machine(&self, id: i64) -> Result<Option<Machine>, StoreError> {
        self.call(move |connection| {
            Ok(connection
                .query_row(
                    &format!("SELECT {COLUMNS} FROM machines WHERE id = ?1"),
                    [id],
                    from_row,
                )
                .optional()?)
        })
        .await
    }

    /// Registers a machine and makes its SSH key pair, together.
    pub async fn create_machine(&self, fields: MachineFields) -> Result<Machine, StoreError> {
        self.call(move |connection| {
            let now = now();
            let transaction = connection.transaction()?;
            let machine = transaction.query_row(
                &format!(
                    "INSERT INTO machines (name, host, ssh_port, ssh_user, mac, power_method, \
                     wol_target, wol_port, color, created_at, updated_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10) RETURNING {COLUMNS}"
                ),
                params![
                    fields.name,
                    fields.host,
                    fields.ssh_port,
                    fields.ssh_user,
                    fields.mac.map(|mac| mac.to_string()),
                    fields.power_method.as_str(),
                    fields.wol_target.map(|target| target.to_string()),
                    fields.wol_port,
                    fields.color,
                    now,
                ],
                from_row,
            )?;
            crate::keys::create_active_key(&transaction, machine.id)?;
            transaction.commit()?;
            Ok(machine)
        })
        .await
    }

    /// Sets a machine's MAC address only when none is stored yet, so a MAC
    /// discovered over SSH never overwrites one the user chose.
    pub async fn set_machine_mac_if_empty(
        &self,
        id: i64,
        mac: MacAddress,
    ) -> Result<bool, DbError> {
        self.call(move |connection| {
            let changed = connection.execute(
                "UPDATE machines SET mac = ?2, updated_at = ?3 WHERE id = ?1 AND mac IS NULL",
                params![id, mac.to_string(), now()],
            )?;
            Ok(changed > 0)
        })
        .await
    }

    /// Replaces a machine's fields. `None` when there is no such machine.
    pub async fn update_machine(
        &self,
        id: i64,
        fields: MachineFields,
    ) -> Result<Option<Machine>, StoreError> {
        self.call(move |connection| {
            Ok(connection
                .query_row(
                    &format!(
                        "UPDATE machines SET name = ?2, host = ?3, ssh_port = ?4, ssh_user = ?5, \
                         mac = ?6, power_method = ?7, wol_target = ?8, wol_port = ?9, \
                         color = ?10, updated_at = ?11 WHERE id = ?1 RETURNING {COLUMNS}"
                    ),
                    params![
                        id,
                        fields.name,
                        fields.host,
                        fields.ssh_port,
                        fields.ssh_user,
                        fields.mac.map(|mac| mac.to_string()),
                        fields.power_method.as_str(),
                        fields.wol_target.map(|target| target.to_string()),
                        fields.wol_port,
                        fields.color,
                        now(),
                    ],
                    from_row,
                )
                .optional()?)
        })
        .await
    }

    /// Whether a machine was deleted.
    pub async fn delete_machine(&self, id: i64) -> Result<bool, StoreError> {
        self.call(move |connection| {
            Ok(connection.execute("DELETE FROM machines WHERE id = ?1", [id])? > 0)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> MachineInput {
        MachineInput {
            name: Some("mac-mini-1".into()),
            host: Some("192.168.1.20".into()),
            ssh_user: Some("coder".into()),
            ..Default::default()
        }
    }

    #[test]
    fn a_minimal_machine_gets_defaults() {
        let fields = input().validate().unwrap();
        assert_eq!(fields.ssh_port, 22);
        assert_eq!(fields.power_method, PowerMethod::Wol);
        assert_eq!(fields.mac, None);
        assert_eq!(fields.wol_target, None);
    }

    #[test]
    fn blank_optional_fields_are_unset() {
        let fields = MachineInput {
            mac: Some("  ".into()),
            wol_target: Some("".into()),
            power_method: Some(" ".into()),
            ..input()
        }
        .validate()
        .unwrap();
        assert_eq!(
            (fields.mac, fields.wol_target, fields.power_method),
            (None, None, PowerMethod::Wol)
        );
    }

    fn error_field(input: MachineInput) -> &'static str {
        input.validate().unwrap_err().field
    }

    #[test]
    fn every_field_is_checked() {
        let cases: Vec<(MachineInput, &str)> = vec![
            (
                MachineInput {
                    name: None,
                    ..input()
                },
                "name",
            ),
            (
                MachineInput {
                    name: Some("Mac Mini".into()),
                    ..input()
                },
                "name",
            ),
            (
                MachineInput {
                    name: Some("-mini".into()),
                    ..input()
                },
                "name",
            ),
            (
                MachineInput {
                    name: Some("a".repeat(33)),
                    ..input()
                },
                "name",
            ),
            (
                MachineInput {
                    host: Some("-oProxyCommand=x".into()),
                    ..input()
                },
                "host",
            ),
            (
                MachineInput {
                    host: Some("mac mini.local".into()),
                    ..input()
                },
                "host",
            ),
            (
                MachineInput {
                    host: Some("host;rm".into()),
                    ..input()
                },
                "host",
            ),
            (
                MachineInput {
                    ssh_user: Some("-l".into()),
                    ..input()
                },
                "ssh_user",
            ),
            (
                MachineInput {
                    ssh_user: Some("coder$(id)".into()),
                    ..input()
                },
                "ssh_user",
            ),
            (
                MachineInput {
                    ssh_port: Some(0),
                    ..input()
                },
                "ssh_port",
            ),
            (
                MachineInput {
                    ssh_port: Some(70000),
                    ..input()
                },
                "ssh_port",
            ),
            (
                MachineInput {
                    mac: Some("01:00:5e:00:00:01".into()),
                    ..input()
                },
                "mac",
            ),
            (
                MachineInput {
                    power_method: Some("magic".into()),
                    ..input()
                },
                "power_method",
            ),
            (
                MachineInput {
                    wol_target: Some("224.0.0.1".into()),
                    ..input()
                },
                "wol_target",
            ),
            (
                MachineInput {
                    wol_target: Some("fe80::1".into()),
                    ..input()
                },
                "wol_target",
            ),
            (
                MachineInput {
                    wol_port: Some(-1),
                    ..input()
                },
                "wol_port",
            ),
        ];
        for (input, field) in cases {
            let debug = format!("{input:?}");
            assert_eq!(error_field(input), field, "{debug}");
        }
    }

    #[test]
    fn hosts_are_normalized() {
        assert_eq!(
            normalize_host("192.168.1.20").as_deref(),
            Some("192.168.1.20")
        );
        assert_eq!(normalize_host("[fe80::1]").as_deref(), Some("fe80::1"));
        assert_eq!(
            normalize_host("Mac-Mini.local.").as_deref(),
            Some("mac-mini.local")
        );
        assert_eq!(normalize_host("n100").as_deref(), Some("n100"));
        assert_eq!(normalize_host("a..b"), None);
        assert_eq!(normalize_host(&format!("{}.lan", "a".repeat(64))), None);
    }

    #[tokio::test]
    async fn machines_round_trip_through_the_database() {
        let db = Db::open_in_memory().unwrap();
        let created = db
            .create_machine(
                MachineInput {
                    mac: Some("AA-BB-CC-00-11-22".into()),
                    wol_target: Some("192.168.1.255".into()),
                    wol_port: Some(7),
                    ..input()
                }
                .validate()
                .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(created.mac.unwrap().to_string(), "aa:bb:cc:00:11:22");
        assert_eq!(created.wol_port, Some(7));
        assert_eq!(
            db.get_machine(created.id).await.unwrap(),
            Some(created.clone())
        );

        let renamed = db
            .update_machine(
                created.id,
                MachineInput {
                    name: Some("mini".into()),
                    ..input()
                }
                .validate()
                .unwrap(),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(renamed.id, created.id);
        assert_eq!(renamed.name, "mini");
        assert_eq!(renamed.mac, None);
        assert_eq!(db.list_machines().await.unwrap(), vec![renamed]);

        assert!(db.delete_machine(created.id).await.unwrap());
        assert!(!db.delete_machine(created.id).await.unwrap());
        assert_eq!(db.get_machine(created.id).await.unwrap(), None);
        assert!(
            db.update_machine(created.id, input().validate().unwrap())
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn set_machine_mac_if_empty_does_not_overwrite() {
        let db = Db::open_in_memory().unwrap();
        let created = db
            .create_machine(input().validate().unwrap())
            .await
            .unwrap();
        assert_eq!(created.mac, None);

        let first: MacAddress = "84:47:09:2a:bd:2a".parse().unwrap();
        let second: MacAddress = "aa:bb:cc:dd:ee:ff".parse().unwrap();
        assert!(
            db.set_machine_mac_if_empty(created.id, first)
                .await
                .unwrap()
        );
        assert_eq!(
            db.get_machine(created.id).await.unwrap().unwrap().mac,
            Some(first)
        );

        assert!(
            !db.set_machine_mac_if_empty(created.id, second)
                .await
                .unwrap()
        );
        assert_eq!(
            db.get_machine(created.id).await.unwrap().unwrap().mac,
            Some(first)
        );
    }

    #[tokio::test]
    async fn names_are_unique() {
        let db = Db::open_in_memory().unwrap();
        db.create_machine(input().validate().unwrap())
            .await
            .unwrap();
        let error = db
            .create_machine(input().validate().unwrap())
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::NameTaken), "{error}");
    }
}
