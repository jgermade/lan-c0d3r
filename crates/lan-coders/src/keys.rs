//! The gateway's SSH identity: one ed25519 key pair per machine, the
//! `authorized_keys` line that lets it in, the machines' pinned host keys,
//! and the gateway's id (STACK.md, security invariant 10).
//!
//! Private keys live in the database (a 0600 file) and never leave the
//! gateway: nothing here serializes or logs them.

use std::fmt;
use std::net::IpAddr;

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use russh::keys::ssh_key::LineEnding;
use russh::keys::ssh_key::rand_core::UnwrapErr;
use russh::keys::{Algorithm, HashAlg, PrivateKey, PublicKey};

use crate::db::{Db, DbError, unix_now};

/// A fresh ed25519 key pair, from the operating system's randomness.
pub fn generate() -> PrivateKey {
    PrivateKey::random(&mut UnwrapErr(getrandom::SysRng), Algorithm::Ed25519)
        .expect("ed25519 key generation does not fail")
}

/// `bytes` random bytes, as lowercase hex.
pub fn random_hex(bytes: usize) -> String {
    let mut buffer = vec![0u8; bytes];
    getrandom::fill(&mut buffer).expect("the operating system's randomness");
    buffer.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `ssh-ed25519 AAAA…`, without a comment.
pub fn openssh_public(key: &PublicKey) -> String {
    let mut key = key.clone();
    key.set_comment("");
    key.to_openssh()
        .expect("encoding a public key does not fail")
        .trim()
        .to_string()
}

/// The base64 part of a public key: what finds lan-coders' own lines in an
/// `authorized_keys` file, since it is unique to the key.
pub fn key_blob(key: &PublicKey) -> String {
    let line = openssh_public(key);
    line.split_whitespace()
        .nth(1)
        .unwrap_or_default()
        .to_string()
}

pub fn fingerprint(key: &PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

pub fn parse_public(text: &str) -> Option<PublicKey> {
    PublicKey::from_openssh(text.trim()).ok()
}

/// The comment that marks a line as this gateway's, for this machine.
pub fn line_comment(gateway_id: &str, machine_id: i64) -> String {
    format!("lan-coders:{gateway_id}:{machine_id}")
}

/// The line a machine's `authorized_keys` gets: usable only from the
/// gateway's address, with no agent or X11 forwarding and no `~/.ssh/rc`,
/// with a terminal and port forwarding restricted strictly to `127.0.0.1:5900`
/// (the machine's local VNC server).
pub fn authorized_keys_line(
    key: &PublicKey,
    from: IpAddr,
    gateway_id: &str,
    machine_id: i64,
) -> String {
    format!(
        "from=\"{from}\",restrict,pty,port-forwarding,permitopen=\"127.0.0.1:5900\" {} {}",
        openssh_public(key),
        line_comment(gateway_id, machine_id)
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyRole {
    /// The key lan-coders uses.
    Active,
    /// A key being rotated in: its line is added, not yet proven.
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

/// One of a machine's key pairs.
#[derive(Clone)]
pub struct MachineKey {
    pub id: i64,
    pub machine_id: i64,
    pub role: KeyRole,
    pub private: PrivateKey,
    pub public: PublicKey,
    pub created_at: i64,
    /// When the machine first accepted it.
    pub verified_at: Option<i64>,
}

/// Never prints the private key.
impl fmt::Debug for MachineKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MachineKey")
            .field("id", &self.id)
            .field("machine_id", &self.machine_id)
            .field("role", &self.role)
            .field("public", &fingerprint(&self.public))
            .field("verified_at", &self.verified_at)
            .finish_non_exhaustive()
    }
}

/// What the gateway knows of a machine's host key.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostKeys {
    /// The key the user confirmed: connections to anything else are refused.
    pub pinned: Option<PublicKey>,
    pub pinned_at: Option<i64>,
    /// The key the machine last showed, when it is not the pinned one.
    pub offered: Option<PublicKey>,
    pub offered_at: Option<i64>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PinError {
    /// No key has been fetched from the machine to pin.
    NothingOffered,
    /// The fingerprint the user confirmed is not the one fetched.
    FingerprintMismatch,
}

fn store_key(
    transaction: &Transaction<'_>,
    machine_id: i64,
    role: KeyRole,
    key: &PrivateKey,
) -> Result<(), DbError> {
    let private = key
        .to_openssh(LineEnding::LF)
        .map_err(|error| DbError::Corrupt(format!("encoding a key: {error}")))?;
    transaction.execute(
        "INSERT INTO machine_keys (machine_id, role, private_key, public_key, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            machine_id,
            role.as_str(),
            private.as_str(),
            openssh_public(key.public_key()),
            unix_now()
        ],
    )?;
    Ok(())
}

/// Gives a newly registered machine its key pair, in the same transaction.
pub fn create_active_key(transaction: &Transaction<'_>, machine_id: i64) -> Result<(), DbError> {
    store_key(transaction, machine_id, KeyRole::Active, &generate())
}

fn load_key(
    connection: &Connection,
    machine_id: i64,
    role: KeyRole,
) -> Result<Option<MachineKey>, DbError> {
    let row = connection
        .query_row(
            "SELECT id, private_key, created_at, verified_at FROM machine_keys \
             WHERE machine_id = ?1 AND role = ?2",
            params![machine_id, role.as_str()],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                ))
            },
        )
        .optional()?;
    let Some((id, private, created_at, verified_at)) = row else {
        return Ok(None);
    };
    let private = PrivateKey::from_openssh(&private).map_err(|error| {
        DbError::Corrupt(format!(
            "machine {machine_id}'s {} key: {error}",
            role.as_str()
        ))
    })?;
    Ok(Some(MachineKey {
        id,
        machine_id,
        role,
        public: private.public_key().clone(),
        private,
        created_at,
        verified_at,
    }))
}

fn load_host_keys(connection: &Connection, machine_id: i64) -> Result<HostKeys, DbError> {
    let row = connection
        .query_row(
            "SELECT pinned, pinned_at, offered, offered_at FROM host_keys WHERE machine_id = ?1",
            [machine_id],
            |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, Option<i64>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                ))
            },
        )
        .optional()?;
    let Some((pinned, pinned_at, offered, offered_at)) = row else {
        return Ok(HostKeys::default());
    };
    Ok(HostKeys {
        pinned: pinned.as_deref().and_then(parse_public),
        pinned_at,
        offered: offered.as_deref().and_then(parse_public),
        offered_at,
    })
}

impl Db {
    /// The gateway's id, made on first use. It tells this gateway's
    /// `authorized_keys` lines from another's.
    pub async fn gateway_id(&self) -> Result<String, DbError> {
        self.call(|connection| {
            let transaction = connection.transaction()?;
            let existing: Option<String> = transaction
                .query_row(
                    "SELECT value FROM settings WHERE name = 'gateway_id'",
                    [],
                    |row| row.get(0),
                )
                .optional()?;
            let id = match existing {
                Some(id) => id,
                None => {
                    let id = random_hex(6);
                    transaction.execute(
                        "INSERT INTO settings (name, value) VALUES ('gateway_id', ?1)",
                        [&id],
                    )?;
                    id
                }
            };
            transaction.commit()?;
            Ok(id)
        })
        .await
    }

    pub async fn machine_key(
        &self,
        machine_id: i64,
        role: KeyRole,
    ) -> Result<Option<MachineKey>, DbError> {
        self.call(move |connection| load_key(connection, machine_id, role))
            .await
    }

    /// The machine's active key, made now if it has none (machines
    /// registered before M2).
    pub async fn ensure_active_key(&self, machine_id: i64) -> Result<MachineKey, DbError> {
        self.call(move |connection| {
            if let Some(key) = load_key(connection, machine_id, KeyRole::Active)? {
                return Ok(key);
            }
            let transaction = connection.transaction()?;
            create_active_key(&transaction, machine_id)?;
            transaction.commit()?;
            load_key(connection, machine_id, KeyRole::Active)?
                .ok_or_else(|| DbError::Corrupt("the new key is missing".into()))
        })
        .await
    }

    /// Starts a rotation: a new key pair in the `next` role, replacing any
    /// left over from a rotation that failed.
    pub async fn create_next_key(&self, machine_id: i64) -> Result<MachineKey, DbError> {
        self.call(move |connection| {
            let transaction = connection.transaction()?;
            transaction.execute(
                "DELETE FROM machine_keys WHERE machine_id = ?1 AND role = 'next'",
                [machine_id],
            )?;
            store_key(&transaction, machine_id, KeyRole::Next, &generate())?;
            transaction.commit()?;
            load_key(connection, machine_id, KeyRole::Next)?
                .ok_or_else(|| DbError::Corrupt("the new key is missing".into()))
        })
        .await
    }

    /// Ends a rotation: the next key, proven to work, becomes the active one
    /// and the old active key is deleted.
    pub async fn promote_next_key(&self, machine_id: i64) -> Result<(), DbError> {
        self.call(move |connection| {
            let transaction = connection.transaction()?;
            transaction.execute(
                "DELETE FROM machine_keys WHERE machine_id = ?1 AND role = 'active'",
                [machine_id],
            )?;
            let promoted = transaction.execute(
                "UPDATE machine_keys SET role = 'active', verified_at = coalesce(verified_at, ?2) \
                 WHERE machine_id = ?1 AND role = 'next'",
                params![machine_id, unix_now()],
            )?;
            if promoted != 1 {
                return Err(DbError::Corrupt("no next key to promote".into()));
            }
            transaction.commit()?;
            Ok(())
        })
        .await
    }

    pub async fn discard_next_key(&self, machine_id: i64) -> Result<(), DbError> {
        self.call(move |connection| {
            connection.execute(
                "DELETE FROM machine_keys WHERE machine_id = ?1 AND role = 'next'",
                [machine_id],
            )?;
            Ok(())
        })
        .await
    }

    /// Replaces every key of a machine with a new, unverified one: for when
    /// the current key no longer works (such as a changed gateway address).
    pub async fn reset_machine_key(&self, machine_id: i64) -> Result<MachineKey, DbError> {
        self.call(move |connection| {
            let transaction = connection.transaction()?;
            transaction.execute(
                "DELETE FROM machine_keys WHERE machine_id = ?1",
                [machine_id],
            )?;
            create_active_key(&transaction, machine_id)?;
            transaction.commit()?;
            load_key(connection, machine_id, KeyRole::Active)?
                .ok_or_else(|| DbError::Corrupt("the new key is missing".into()))
        })
        .await
    }

    /// Records that the machine accepted a key.
    pub async fn mark_key_verified(&self, key_id: i64) -> Result<(), DbError> {
        self.call(move |connection| {
            connection.execute(
                "UPDATE machine_keys SET verified_at = coalesce(verified_at, ?2) WHERE id = ?1",
                params![key_id, unix_now()],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn host_keys(&self, machine_id: i64) -> Result<HostKeys, DbError> {
        self.call(move |connection| load_host_keys(connection, machine_id))
            .await
    }

    /// Records the host key a machine showed, unless it is the pinned one.
    pub async fn offer_host_key(
        &self,
        machine_id: i64,
        key: PublicKey,
    ) -> Result<HostKeys, DbError> {
        self.call(move |connection| {
            let current = load_host_keys(connection, machine_id)?;
            let offered = (current.pinned.as_ref().map(PublicKey::key_data)
                != Some(key.key_data()))
            .then(|| openssh_public(&key));
            connection.execute(
                "INSERT INTO host_keys (machine_id, offered, offered_at) VALUES (?1, ?2, ?3) \
                 ON CONFLICT (machine_id) DO UPDATE SET offered = ?2, offered_at = ?3",
                params![machine_id, offered, offered.as_ref().map(|_| unix_now())],
            )?;
            load_host_keys(connection, machine_id)
        })
        .await
    }

    /// Pins the offered host key, if `fingerprint` is the one the user was
    /// shown for it.
    pub async fn pin_offered_host_key(
        &self,
        machine_id: i64,
        fingerprint_shown: String,
    ) -> Result<Result<HostKeys, PinError>, DbError> {
        self.call(move |connection| {
            let current = load_host_keys(connection, machine_id)?;
            let Some(offered) = current.offered else {
                return Ok(Err(PinError::NothingOffered));
            };
            if fingerprint(&offered) != fingerprint_shown.trim() {
                return Ok(Err(PinError::FingerprintMismatch));
            }
            connection.execute(
                "UPDATE host_keys SET pinned = offered, pinned_at = ?2, offered = NULL, \
                 offered_at = NULL WHERE machine_id = ?1",
                params![machine_id, unix_now()],
            )?;
            Ok(Ok(load_host_keys(connection, machine_id)?))
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machines::MachineInput;

    async fn db_with_machine() -> (Db, i64) {
        let db = Db::open_in_memory().unwrap();
        let machine = db
            .create_machine(
                MachineInput {
                    name: Some("mini".into()),
                    host: Some("192.168.1.20".into()),
                    ssh_user: Some("coder".into()),
                    ..Default::default()
                }
                .validate()
                .unwrap(),
            )
            .await
            .unwrap();
        (db, machine.id)
    }

    #[test]
    fn lines_are_restricted_to_the_gateway() {
        let key = generate();
        let line = authorized_keys_line(
            key.public_key(),
            "192.168.1.2".parse().unwrap(),
            "a1b2c3d4e5f6",
            7,
        );
        let blob = key_blob(key.public_key());
        assert_eq!(
            line,
            format!(
                "from=\"192.168.1.2\",restrict,pty,port-forwarding,permitopen=\"127.0.0.1:5900\" ssh-ed25519 {blob} lan-coders:a1b2c3d4e5f6:7"
            )
        );
        assert_eq!(blob.len(), 68);
        assert!(fingerprint(key.public_key()).starts_with("SHA256:"));
    }

    #[test]
    fn debug_output_hides_private_keys() {
        let private = generate();
        let key = MachineKey {
            id: 1,
            machine_id: 1,
            role: KeyRole::Active,
            public: private.public_key().clone(),
            private: private.clone(),
            created_at: 0,
            verified_at: None,
        };
        let debug = format!("{key:?}");
        let pem = private.to_openssh(LineEnding::LF).unwrap();
        let secret_line = pem.lines().nth(1).unwrap();
        assert!(!debug.contains(secret_line), "{debug}");
        assert!(debug.contains("SHA256:"));
    }

    #[tokio::test]
    async fn machines_get_a_key_at_registration() {
        let (db, id) = db_with_machine().await;
        let key = db.machine_key(id, KeyRole::Active).await.unwrap().unwrap();
        assert_eq!(key.verified_at, None);
        let again = db.ensure_active_key(id).await.unwrap();
        assert_eq!(key_blob(&again.public), key_blob(&key.public), "kept");
    }

    #[tokio::test]
    async fn the_gateway_id_is_made_once() {
        let db = Db::open_in_memory().unwrap();
        let id = db.gateway_id().await.unwrap();
        assert_eq!(id.len(), 12);
        assert!(id.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(db.gateway_id().await.unwrap(), id);
    }

    #[tokio::test]
    async fn rotations_promote_the_next_key() {
        let (db, id) = db_with_machine().await;
        let old = db.machine_key(id, KeyRole::Active).await.unwrap().unwrap();
        let next = db.create_next_key(id).await.unwrap();
        let retry = db.create_next_key(id).await.unwrap();
        assert_ne!(
            key_blob(&next.public),
            key_blob(&retry.public),
            "a retry replaces it"
        );

        db.promote_next_key(id).await.unwrap();
        let active = db.machine_key(id, KeyRole::Active).await.unwrap().unwrap();
        assert_eq!(key_blob(&active.public), key_blob(&retry.public));
        assert!(active.verified_at.is_some());
        assert_ne!(key_blob(&active.public), key_blob(&old.public));
        assert!(db.machine_key(id, KeyRole::Next).await.unwrap().is_none());
        assert!(
            db.promote_next_key(id).await.is_err(),
            "nothing left to promote"
        );
    }

    #[tokio::test]
    async fn keys_go_with_their_machine() {
        let (db, id) = db_with_machine().await;
        db.create_next_key(id).await.unwrap();
        db.offer_host_key(id, generate().public_key().clone())
            .await
            .unwrap();
        assert!(db.delete_machine(id).await.unwrap());
        let count: i64 = db
            .call(|c| {
                Ok::<_, DbError>(
                    c.query_row("SELECT count(*) FROM machine_keys", [], |r| r.get(0))?,
                )
            })
            .await
            .unwrap();
        assert_eq!(count, 0);
        assert_eq!(db.host_keys(id).await.unwrap(), HostKeys::default());
    }

    #[tokio::test]
    async fn host_keys_are_pinned_by_the_fingerprint_shown() {
        let (db, id) = db_with_machine().await;
        let host = generate();
        let shown = fingerprint(host.public_key());

        assert_eq!(
            db.pin_offered_host_key(id, shown.clone()).await.unwrap(),
            Err(PinError::NothingOffered)
        );
        let offered = db
            .offer_host_key(id, host.public_key().clone())
            .await
            .unwrap();
        assert!(offered.offered.is_some() && offered.pinned.is_none());
        assert_eq!(
            db.pin_offered_host_key(id, fingerprint(generate().public_key()))
                .await
                .unwrap(),
            Err(PinError::FingerprintMismatch)
        );
        let pinned = db.pin_offered_host_key(id, shown).await.unwrap().unwrap();
        assert_eq!(
            pinned.pinned.as_ref().map(key_blob),
            Some(key_blob(host.public_key()))
        );
        assert_eq!(pinned.offered, None);

        // Showing the pinned key again offers nothing; another key is offered.
        let same = db
            .offer_host_key(id, host.public_key().clone())
            .await
            .unwrap();
        assert_eq!(same.offered, None);
        let other = db
            .offer_host_key(id, generate().public_key().clone())
            .await
            .unwrap();
        assert!(other.offered.is_some());
        assert_eq!(
            other.pinned, pinned.pinned,
            "the pin stays until the user pins again"
        );
    }
}
