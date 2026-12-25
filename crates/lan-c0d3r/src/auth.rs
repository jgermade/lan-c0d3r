//! Access control: the TOTP secret, first-run setup, devices and their
//! cookies (STACK.md, security invariants 2 to 5).
//!
//! Everything lives in the database (mode 0600), so `lan-c0d3r setup-url`
//! and `lan-c0d3r totp reset`, run as other processes, act on the running
//! server at its next request.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use hmac::{Hmac, KeyInit, Mac};
use std::time::Duration;

use passgate::{CredentialStore, SessionStore};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex, broadcast};

use crate::db::{Db, DbError, set_setting, setting};
use crate::totp::{self, Limiter};
use crate::tunnel::passkeys;

/// The device cookie's name. `__Host-`: browsers keep it only if it is
/// `Secure`, has `Path=/` and no `Domain`, so another subdomain of the tunnel
/// server cannot set one for us.
pub const COOKIE: &str = "__Host-lan-c0d3r";
/// The cookie of the browser that opened the setup link, until it enrolls.
pub const SETUP_COOKIE: &str = "__Host-lan-c0d3r-setup";
/// The most browsers keep a cookie: 400 days.
pub const COOKIE_MAX_AGE: i64 = 400 * 24 * 3600;
/// A device not used for this long stops working.
pub const DEVICE_IDLE_LIMIT: i64 = 30 * 24 * 3600;
/// "Last seen" is written at most this often, to spare the SD card.
pub const LAST_SEEN_EVERY: i64 = 600;
/// An enrollment (setup, or a new secret) must be confirmed within this.
pub const PENDING_LIFETIME: i64 = 3600;
pub const MAX_DEVICE_NAME: usize = 60;
/// The setting that, set to `off`, lets the tunnel through without TOTP.
/// Who gets in through the tunnel: absent for `Totp`, "off", or `PASSKEY_AT`
/// and the address. Older versions read anything but "off" as `Totp`.
const TUNNEL_ACCESS: &str = "tunnel_totp";
const PASSKEY_AT: &str = "passkey ";
/// The setting with how long a passkey session lasts unused where the browser
/// cannot bind it to the device, in minutes: one of `UNBOUND_MINUTES`.
const UNBOUND: &str = "tunnel_unbound_minutes";
/// passgate's own limit, the default, up to what bound sessions have.
pub const UNBOUND_MINUTES: [i64; 4] = [10, 60, 12 * 60, 24 * 60];
/// How long a session lives without use in any case (passgate's default).
const IDLE: Duration = Duration::from_secs(24 * 3600);
/// Sent to `revocations` instead of a device: who needs one may have changed.
pub const ACCESS_CHANGED: i64 = 0;

/// Wall-clock time in Unix seconds. Tests move it forward to reach the next
/// TOTP step.
#[derive(Clone, Debug, Default)]
pub struct Clock {
    offset: Arc<AtomicI64>,
}

impl Clock {
    pub fn now(&self) -> i64 {
        crate::db::unix_now() + self.offset.load(Ordering::Relaxed)
    }

    /// Moves this clock (and its clones) forward, for tests.
    pub fn advance(&self, seconds: i64) {
        self.offset.fetch_add(seconds, Ordering::Relaxed);
    }
}

/// Which listener a request came through.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Via {
    Lan,
    Tunnel,
}

/// Who gets in through the tunnel (invariant 1). The LAN always takes TOTP.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TunnelAccess {
    /// Whoever signs in with a code, or with a passkey.
    Totp,
    /// Only whoever signs in with a passkey.
    Passkey,
    /// Whoever the tunnel server lets through.
    Off,
}

impl Via {
    pub fn as_str(self) -> &'static str {
        match self {
            Via::Lan => "lan",
            Via::Tunnel => "tunnel",
        }
    }

    fn parse(value: &str) -> Via {
        if value == "tunnel" {
            Via::Tunnel
        } else {
            Via::Lan
        }
    }
}

/// A signed-in browser.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Device {
    pub id: i64,
    pub name: String,
    /// The listener it signed in through.
    pub via: Via,
    pub created_at: i64,
    pub last_seen_at: i64,
    /// Signed in over the tunnel with a passkey: it ends with its session.
    pub passkey: bool,
    /// That session is bound to a key the device cannot give away (DBSC).
    /// Only `devices` looks it up.
    pub bound: bool,
}

/// A row of `DEVICE_COLUMNS`: the device and, for a passkey's, its session.
fn device_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<(Device, Option<String>)> {
    let session: Option<String> = row.get(5)?;
    Ok((
        Device {
            id: row.get(0)?,
            name: row.get(1)?,
            via: Via::parse(&row.get::<_, String>(2)?),
            created_at: row.get(3)?,
            last_seen_at: row.get(4)?,
            passkey: session.is_some(),
            bound: false,
        },
        session,
    ))
}

const DEVICE_COLUMNS: &str = "SELECT d.id, d.name, d.via, d.created_at, d.last_seen_at, s.session_id, d.token_hash \
     FROM devices d LEFT JOIN passkey_sessions s ON s.device_id = d.id";

#[derive(Debug)]
pub enum AuthError {
    Db(DbError),
    /// TOTP is not enrolled yet: only setup is possible.
    NotSetUp,
    /// TOTP is enrolled: setup is over.
    AlreadySetUp,
    /// The setup link is wrong, used, or replaced by a newer one.
    BadSetupLink,
    /// No enrollment is waiting for this browser, or it is too old.
    NoEnrollment,
    /// A wrong code; `locked_until` if this failure started a lockout.
    WrongCode {
        locked_until: Option<i64>,
    },
    /// Too many wrong codes: no code is checked until then.
    LockedOut {
        until: i64,
    },
    /// A device name the rules refuse.
    BadName(&'static str),
}

impl From<DbError> for AuthError {
    fn from(error: DbError) -> Self {
        AuthError::Db(error)
    }
}

impl From<rusqlite::Error> for AuthError {
    fn from(error: rusqlite::Error) -> Self {
        AuthError::Db(DbError::Sqlite(error))
    }
}

impl From<passgate::AuthError> for AuthError {
    fn from(error: passgate::AuthError) -> Self {
        AuthError::Db(DbError::Corrupt(format!("passgate: {error}")))
    }
}

impl std::fmt::Display for AuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AuthError::Db(error) => write!(f, "{error}"),
            AuthError::NotSetUp => write!(f, "lan-c0d3r is not set up yet"),
            AuthError::AlreadySetUp => write!(f, "lan-c0d3r is already set up"),
            AuthError::BadSetupLink => write!(
                f,
                "this setup link is not valid: it was used, or a newer one replaced it"
            ),
            AuthError::NoEnrollment => write!(f, "no enrollment is waiting: start again"),
            AuthError::WrongCode { .. } => write!(f, "wrong code"),
            AuthError::LockedOut { .. } => write!(f, "too many wrong codes"),
            AuthError::BadName(rule) => write!(f, "{rule}"),
        }
    }
}

impl std::error::Error for AuthError {}

/// What a browser gets when a code makes it a device: the cookie's value.
#[derive(Debug)]
pub struct SignedIn {
    pub device: Device,
    pub cookie: String,
}

/// An enrollment waiting for its first code.
#[derive(Debug)]
pub struct Enrollment {
    pub secret: Vec<u8>,
    pub created_at: i64,
}

/// The access-control state the handlers share.
#[derive(Clone)]
pub struct Auth {
    db: Db,
    clock: Clock,
    /// The failure limit, held while a code is checked and its step stored,
    /// so two requests cannot both use one code.
    limiter: Arc<Mutex<Limiter>>,
    revoked: broadcast::Sender<i64>,
    /// Labels the secret in authenticator apps.
    label: Arc<str>,
}

impl Auth {
    pub fn new(db: Db, clock: Clock, label: &str) -> Self {
        Auth {
            db,
            clock,
            limiter: Arc::default(),
            revoked: broadcast::channel(64).0,
            label: Arc::from(label),
        }
    }

    pub fn clock(&self) -> &Clock {
        &self.clock
    }

    pub fn now(&self) -> i64 {
        self.clock.now()
    }

    /// The ids of devices revoked from now on (open terminals close on them).
    pub fn revocations(&self) -> broadcast::Receiver<i64> {
        self.revoked.subscribe()
    }

    /// When the failure limit lets codes in again, if it is locked now.
    pub async fn locked_until(&self) -> Option<i64> {
        self.limiter.lock().await.check(self.now()).err()
    }

    pub async fn is_set_up(&self) -> Result<bool, AuthError> {
        Ok(self
            .db
            .call(|connection| Ok::<_, DbError>(setting(connection, "totp_secret")?.is_some()))
            .await?)
    }

    /// A new setup token (for the link), replacing any earlier one.
    /// Refused once TOTP is enrolled.
    pub async fn new_setup_token(&self) -> Result<String, AuthError> {
        let token = random_hex(32);
        let hash = sha256_hex(token.as_bytes());
        self.db
            .call(move |connection| {
                let transaction = connection.transaction().map_err(DbError::from)?;
                if setting(&transaction, "totp_secret")?.is_some() {
                    return Err(AuthError::AlreadySetUp);
                }
                set_setting(&transaction, "setup_token_hash", &hash)?;
                transaction.execute("DELETE FROM totp_pending WHERE purpose = 'setup'", [])?;
                transaction.commit()?;
                Ok(())
            })
            .await?;
        Ok(token)
    }

    /// Spends the setup token: the browser that had it gets a setup session
    /// (the value of its setup cookie) and a secret to enroll.
    pub async fn claim_setup(&self, token: &str) -> Result<String, AuthError> {
        let hash = sha256_hex(token.as_bytes());
        let session = random_hex(32);
        let session_hash = sha256_hex(session.as_bytes());
        let now = self.now();
        self.db
            .call(move |connection| {
                let transaction = connection.transaction().map_err(DbError::from)?;
                if setting(&transaction, "totp_secret")?.is_some() {
                    return Err(AuthError::AlreadySetUp);
                }
                let stored = setting(&transaction, "setup_token_hash")?;
                if !stored.is_some_and(|stored| {
                    totp::constant_time_eq(stored.as_bytes(), hash.as_bytes())
                }) {
                    return Err(AuthError::BadSetupLink);
                }
                transaction.execute("DELETE FROM settings WHERE name = 'setup_token_hash'", [])?;
                transaction.execute(
                    "INSERT OR REPLACE INTO totp_pending (purpose, secret, session_hash, device_id, created_at) \
                     VALUES ('setup', ?1, ?2, NULL, ?3)",
                    params![totp::generate_secret(), session_hash, now],
                )?;
                transaction.commit()?;
                Ok(())
            })
            .await?;
        Ok(session)
    }

    /// The enrollment the setup session `session` holds.
    pub async fn setup_enrollment(&self, session: &str) -> Result<Enrollment, AuthError> {
        let hash = sha256_hex(session.as_bytes());
        let now = self.now();
        self.db
            .call(move |connection| {
                if setting(connection, "totp_secret")?.is_some() {
                    return Err(AuthError::AlreadySetUp);
                }
                pending(connection, "setup", now)?
                    .filter(|(_, stored, _)| {
                        stored.as_deref().is_some_and(|stored| {
                            totp::constant_time_eq(stored.as_bytes(), hash.as_bytes())
                        })
                    })
                    .map(|(enrollment, _, _)| enrollment)
                    .ok_or(AuthError::NoEnrollment)
            })
            .await
    }

    /// Completes setup with a code from the new secret: it becomes the
    /// secret, and this browser the first device.
    pub async fn confirm_setup(
        &self,
        session: &str,
        code: &str,
        name: &str,
        via: Via,
    ) -> Result<SignedIn, AuthError> {
        let name = device_name(name)?;
        let enrollment = self.setup_enrollment(session).await?;
        let mut limiter = self.limiter.lock().await;
        let now = self.now();
        let step = self.check_code(&mut limiter, &enrollment.secret, code, None, now)?;
        let secret = enrollment.secret;
        let signed_in = self
            .db
            .call(move |connection| {
                let transaction = connection.transaction().map_err(DbError::from)?;
                if setting(&transaction, "totp_secret")?.is_some() {
                    return Err(AuthError::AlreadySetUp);
                }
                set_setting(&transaction, "totp_secret", &hex(&secret))?;
                set_setting(&transaction, "totp_last_step", &step.to_string())?;
                transaction.execute("DELETE FROM totp_pending", [])?;
                let signed_in = create_device(&transaction, &name, via, now)?;
                transaction.commit()?;
                Ok(signed_in)
            })
            .await?;
        limiter.succeeded();
        tracing::info!(
            device = signed_in.device.id,
            via = via.as_str(),
            "TOTP set up"
        );
        Ok(signed_in)
    }

    /// Signs a browser in with a code: it becomes a new device.
    pub async fn sign_in(&self, code: &str, name: &str, via: Via) -> Result<SignedIn, AuthError> {
        let name = device_name(name)?;
        self.verify_code(code).await?;
        let now = self.now();
        let signed_in = self
            .db
            .call(move |connection| {
                let transaction = connection.transaction().map_err(DbError::from)?;
                let signed_in = create_device(&transaction, &name, via, now)?;
                transaction.commit()?;
                Ok::<_, AuthError>(signed_in)
            })
            .await?;
        tracing::info!(
            device = signed_in.device.id,
            via = via.as_str(),
            "signed in"
        );
        Ok(signed_in)
    }

    /// Checks a code against the secret, as a sign-in does: for the fresh
    /// code sensitive changes need. It counts toward the limit, and its step
    /// cannot be used again.
    pub async fn verify_code(&self, code: &str) -> Result<(), AuthError> {
        let mut limiter = self.limiter.lock().await;
        let now = self.now();
        if let Err(until) = limiter.check(now) {
            return Err(AuthError::LockedOut { until });
        }
        let (secret, last_step) = self
            .db
            .call(|connection| {
                let secret = setting(connection, "totp_secret")?;
                let last = setting(connection, "totp_last_step")?.and_then(|s| s.parse().ok());
                Ok::<_, DbError>((secret, last))
            })
            .await?;
        let secret = secret
            .and_then(|secret| unhex(&secret))
            .ok_or(AuthError::NotSetUp)?;
        let step = self.check_code(&mut limiter, &secret, code, last_step, now)?;
        self.db
            .call(move |connection| {
                set_setting(connection, "totp_last_step", &step.to_string())?;
                Ok::<_, DbError>(())
            })
            .await?;
        limiter.succeeded();
        Ok(())
    }

    /// Checks `code` with the limiter held; counts a failure.
    fn check_code(
        &self,
        limiter: &mut Limiter,
        secret: &[u8],
        code: &str,
        last_step: Option<i64>,
        now: i64,
    ) -> Result<i64, AuthError> {
        if let Err(until) = limiter.check(now) {
            return Err(AuthError::LockedOut { until });
        }
        match totp::accepted_step(secret, code.trim(), now, last_step) {
            Some(step) => Ok(step),
            None => {
                let locked_until = limiter.failed(now);
                tracing::warn!(failures = limiter.failures(), "wrong TOTP code");
                if let Some(until) = locked_until {
                    tracing::warn!(
                        seconds = until - now,
                        failures = limiter.failures(),
                        "TOTP locked out"
                    );
                }
                Err(AuthError::WrongCode { locked_until })
            }
        }
    }

    /// The device a cookie names, if the cookie is genuine and the device
    /// still exists and was used recently.
    pub async fn device(&self, cookie: &str) -> Result<Option<Device>, AuthError> {
        let Some((id, nonce, signature)) = parse_cookie(cookie) else {
            return Ok(None);
        };
        let now = self.now();
        let nonce_hash = sha256_hex(nonce.as_bytes());
        let signed = format!("{id}.{nonce}");
        let signature = signature.to_string();
        self.db
            .call(move |connection| {
                let key = cookie_key(connection)?;
                if !totp::constant_time_eq(sign(&key, &signed).as_bytes(), signature.as_bytes()) {
                    return Ok(None);
                }
                let row = connection
                    .query_row(
                        &format!("{DEVICE_COLUMNS} WHERE d.id = ?1 AND s.session_id IS NULL"),
                        [id],
                        |row| Ok((device_row(row)?.0, row.get::<_, String>(6)?)),
                    )
                    .optional()?;
                let Some((mut device, stored)) = row else {
                    return Ok(None);
                };
                if !totp::constant_time_eq(stored.as_bytes(), nonce_hash.as_bytes()) {
                    return Ok(None);
                }
                if now - device.last_seen_at > DEVICE_IDLE_LIMIT {
                    connection.execute("DELETE FROM devices WHERE id = ?1", [device.id])?;
                    tracing::info!(device = device.id, "device expired: unused for 30 days");
                    return Ok(None);
                }
                seen(connection, &mut device, now)?;
                Ok(Some(device))
            })
            .await
    }

    /// Whether device `id` still exists, and its session if it signed in with
    /// a passkey: open terminals check it now and then.
    pub async fn is_device(&self, id: i64) -> Result<bool, AuthError> {
        let found = self
            .db
            .call(move |connection| {
                Ok::<_, AuthError>(
                    connection
                        .query_row(
                            &format!("{DEVICE_COLUMNS} WHERE d.id = ?1"),
                            [id],
                            device_row,
                        )
                        .optional()?,
                )
            })
            .await?;
        match found {
            Some((_, Some(session))) => Ok(self.keep_live(id, &session).await?.is_some()),
            other => Ok(other.is_some()),
        }
    }

    /// passgate's session `session`, if it is live; if it ended, device `id`
    /// goes with it.
    async fn keep_live(
        &self,
        id: i64,
        session: &str,
    ) -> Result<Option<passgate::Session>, AuthError> {
        match self.db.passgate().session_by_id(session, self.now()).await {
            Ok(session) => Ok(Some(session)),
            Err(passgate::AuthError::NotFound) => {
                self.revoke(id).await?;
                Ok(None)
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Makes a browser that just signed in with passkey `passkey` a device,
    /// for as long as passgate's session `session` lives. Fails if the
    /// passkey was removed meanwhile.
    pub async fn add_passkey_device(
        &self,
        name: &str,
        session: &str,
        passkey: i64,
    ) -> Result<Device, AuthError> {
        let name = device_name(name)?;
        let session = session.to_string();
        let now = self.now();
        let device = self
            .db
            .call(move |connection| {
                let transaction = connection.transaction().map_err(DbError::from)?;
                // Its device cookie is dropped here: only the session names it.
                let mut device = create_device(&transaction, &name, Via::Tunnel, now)?.device;
                transaction.execute(
                    "INSERT INTO passkey_sessions (device_id, session_id, passkey_id) VALUES (?1, ?2, ?3)",
                    params![device.id, session, passkey],
                )?;
                transaction.commit()?;
                device.passkey = true;
                Ok::<_, AuthError>(device)
            })
            .await?;
        tracing::info!(device = device.id, passkey, "signed in with a passkey");
        Ok(device)
    }

    /// The device of passgate's session `session`, which the caller has just
    /// checked.
    pub async fn passkey_device(&self, session: &str) -> Result<Option<Device>, AuthError> {
        let session = session.to_string();
        let now = self.now();
        self.db
            .call(move |connection| {
                let device = connection
                    .query_row(
                        &format!("{DEVICE_COLUMNS} WHERE s.session_id = ?1"),
                        [session],
                        device_row,
                    )
                    .optional()?;
                let Some((mut device, _)) = device else {
                    return Ok(None);
                };
                seen(connection, &mut device, now)?;
                Ok(Some(device))
            })
            .await
    }

    /// Ends every device that signed in with passkey `passkey` and forgets
    /// where it works. `false` if there was none.
    pub async fn forget_passkey(&self, passkey: i64) -> Result<bool, AuthError> {
        let (known, ended) = self
            .db
            .call(move |connection| {
                let transaction = connection.transaction().map_err(DbError::from)?;
                let ended = transaction
                    .prepare(
                        "SELECT device_id, session_id FROM passkey_sessions WHERE passkey_id = ?1",
                    )?
                    .query_map([passkey], |row| {
                        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                for (device, _) in &ended {
                    transaction.execute("DELETE FROM devices WHERE id = ?1", [device])?;
                }
                let known =
                    transaction.execute("DELETE FROM tunnel_passkeys WHERE id = ?1", [passkey])?;
                transaction.commit()?;
                Ok::<_, AuthError>((known > 0, ended))
            })
            .await?;
        for (device, session) in ended {
            let _ = self.revoked.send(device);
            self.db.passgate().delete_session(&session).await?;
        }
        Ok(known)
    }

    /// Whether a request that came `via` needs a signed-in device: always on
    /// the LAN; over the tunnel unless the user left that to the tunnel
    /// server (invariant 1). When the database fails, it does.
    pub async fn device_required(&self, via: Via) -> bool {
        via == Via::Lan
            || !matches!(
                self.db.setting(TUNNEL_ACCESS).await,
                Ok(Some(value)) if value == "off"
            )
    }

    /// Who gets in through the tunnel at `origin`, its address. Read from the
    /// database each time, so `lan-c0d3r totp reset` in another process counts
    /// at once. Passkeys work at one address only: anywhere else than where it
    /// was turned on, `Passkey` counts as `Totp`.
    pub async fn tunnel_access(&self, origin: &str) -> Result<TunnelAccess, AuthError> {
        let stored = self.db.setting(TUNNEL_ACCESS).await?;
        Ok(match stored.as_deref() {
            Some("off") => TunnelAccess::Off,
            Some(value) if value.strip_prefix(PASSKEY_AT) == Some(origin) => TunnelAccess::Passkey,
            _ => TunnelAccess::Totp,
        })
    }

    /// Whether `Passkey` was turned on at another address than `origin`, so
    /// that it no longer applies.
    pub async fn passkey_access_lapsed(&self, origin: &str) -> Result<bool, AuthError> {
        let stored = self.db.setting(TUNNEL_ACCESS).await?;
        Ok(stored
            .as_deref()
            .and_then(|value| value.strip_prefix(PASSKEY_AT))
            .is_some_and(|at| at != origin))
    }

    /// Changes who gets in through the tunnel at `origin`. Callers ask for a
    /// fresh code first (invariant 4), and for `Passkey`, that one works.
    /// With `Passkey`, devices that signed in there with a code are gone.
    pub async fn set_tunnel_access(
        &self,
        access: TunnelAccess,
        origin: &str,
    ) -> Result<(), AuthError> {
        let passkey = format!("{PASSKEY_AT}{origin}");
        let ended = self
            .db
            .call(move |connection| {
                let transaction = connection.transaction().map_err(DbError::from)?;
                let mut ended = Vec::new();
                match access {
                    TunnelAccess::Totp => {
                        transaction
                            .execute("DELETE FROM settings WHERE name = ?1", [TUNNEL_ACCESS])?;
                    }
                    TunnelAccess::Off => set_setting(&transaction, TUNNEL_ACCESS, "off")?,
                    TunnelAccess::Passkey => {
                        set_setting(&transaction, TUNNEL_ACCESS, &passkey)?;
                        ended = transaction
                            .prepare(
                                "DELETE FROM devices WHERE via = 'tunnel' AND id NOT IN \
                                 (SELECT device_id FROM passkey_sessions) RETURNING id",
                            )?
                            .query_map([], |row| row.get::<_, i64>(0))?
                            .collect::<Result<Vec<_>, _>>()?;
                    }
                }
                transaction.commit()?;
                Ok::<_, AuthError>(ended)
            })
            .await?;
        for device in ended.into_iter().chain([ACCESS_CHANGED]) {
            let _ = self.revoked.send(device);
        }
        tracing::info!(?access, "access over the tunnel changed");
        Ok(())
    }

    /// How long a passkey session that is not bound to its device lasts
    /// unused, in minutes.
    pub async fn unbound_minutes(&self) -> Result<i64, AuthError> {
        let stored = self.db.setting(UNBOUND).await?;
        Ok(stored
            .and_then(|value| value.parse().ok())
            .filter(|minutes| UNBOUND_MINUTES.contains(minutes))
            .unwrap_or(UNBOUND_MINUTES[0]))
    }

    /// Changes it, to one of `UNBOUND_MINUTES`. Callers ask for a fresh code
    /// first (invariant 4). Sessions with longer left are cut to it now; the
    /// rest get it with their next request.
    pub async fn set_unbound_minutes(&self, minutes: i64) -> Result<(), AuthError> {
        self.db.set_setting(UNBOUND, minutes.to_string()).await?;
        let now = self.now();
        let passgate = self.db.passgate();
        for session in passgate.sessions_by_user(passkeys::OWNER, now).await? {
            if !session.is_device_bound() && session.expires_at > now + minutes * 60 {
                self.extend_unbound(&session.id, minutes).await?;
            }
        }
        tracing::info!(minutes, "how long unbound passkey sessions last changed");
        Ok(())
    }

    /// Lets passgate's session `session`, in use now, last as long as was
    /// chosen, if it is not bound to its device. Returns when it ends, if
    /// that changed. passgate itself allows 10 minutes at most and renews
    /// those, so there is nothing to do for them.
    pub async fn keep_unbound(
        &self,
        session: &passgate::Session,
    ) -> Result<Option<i64>, AuthError> {
        if session.is_device_bound() {
            return Ok(None);
        }
        let minutes = self.unbound_minutes().await?;
        let left = session.expires_at - self.now();
        // Not at every request: once a twelfth of it has gone by.
        if minutes == UNBOUND_MINUTES[0]
            || session.expires_at >= session.absolute_expires_at
            || left > minutes * 55
        {
            return Ok(None);
        }
        self.extend_unbound(&session.id, minutes).await
    }

    async fn extend_unbound(&self, id: &str, minutes: i64) -> Result<Option<i64>, AuthError> {
        let lifetime = Duration::from_secs(minutes.unsigned_abs() * 60);
        let ends = self
            .db
            .passgate()
            .extend_unbound_session(id, self.now(), lifetime, IDLE)
            .await?;
        Ok(ends)
    }

    pub async fn devices(&self) -> Result<Vec<Device>, AuthError> {
        let now = self.now();
        let found = self
            .db
            .call(move |connection| {
                connection.execute(
                    "DELETE FROM devices WHERE last_seen_at < ?1",
                    [now - DEVICE_IDLE_LIMIT],
                )?;
                let devices = connection
                    .prepare(&format!(
                        "{DEVICE_COLUMNS} ORDER BY d.last_seen_at DESC, d.id"
                    ))?
                    .query_map([], device_row)?
                    .collect::<Result<Vec<_>, _>>()?;
                Ok::<_, AuthError>(devices)
            })
            .await?;
        let mut devices = Vec::with_capacity(found.len());
        for (mut device, session) in found {
            if let Some(session) = session {
                let Some(session) = self.keep_live(device.id, &session).await? else {
                    continue;
                };
                device.bound = session.is_device_bound();
            }
            devices.push(device);
        }
        self.db.passgate().delete_expired_sessions(now).await?;
        Ok(devices)
    }

    /// Signs out everyone who signed in through the tunnel: its address is
    /// no longer the gateway's. Browsers would keep sending their cookies to
    /// whoever has that address next.
    pub async fn leave_tunnel(&self) -> Result<(), AuthError> {
        let ids = self
            .db
            .call(|connection| {
                let ids = connection
                    .prepare("SELECT id FROM devices WHERE via = 'tunnel'")?
                    .query_map([], |row| row.get(0))?
                    .collect::<Result<Vec<i64>, _>>()?;
                Ok::<_, AuthError>(ids)
            })
            .await?;
        for id in ids {
            self.revoke(id).await?;
        }
        Ok(())
    }

    /// Removes a device; its next request, and its open terminals, fail.
    /// `false` if there was none.
    pub async fn revoke(&self, id: i64) -> Result<bool, AuthError> {
        let (removed, session) = self
            .db
            .call(move |connection| {
                let session: Option<String> = connection
                    .query_row(
                        "SELECT session_id FROM passkey_sessions WHERE device_id = ?1",
                        [id],
                        |row| row.get(0),
                    )
                    .optional()?;
                let removed = connection.execute("DELETE FROM devices WHERE id = ?1", [id])?;
                Ok::<_, AuthError>((removed > 0, session))
            })
            .await?;
        if let Some(session) = session {
            self.db.passgate().delete_session(&session).await?;
        }
        if removed {
            let _ = self.revoked.send(id);
            tracing::info!(device = id, "device revoked");
        }
        Ok(removed)
    }

    /// Starts replacing the secret, for `device`, which entered a fresh code
    /// already: a new secret to enroll, which replaces the old one only once
    /// a code from it is entered.
    pub async fn start_replace(&self, device: i64) -> Result<(), AuthError> {
        let now = self.now();
        self.db
            .call(move |connection| {
                connection.execute(
                    "INSERT OR REPLACE INTO totp_pending (purpose, secret, session_hash, device_id, created_at) \
                     VALUES ('replace', ?1, NULL, ?2, ?3)",
                    params![totp::generate_secret(), device, now],
                )?;
                Ok::<_, AuthError>(())
            })
            .await
    }

    /// The new secret `device` is enrolling.
    pub async fn replace_enrollment(&self, device: i64) -> Result<Enrollment, AuthError> {
        let now = self.now();
        self.db
            .call(move |connection| {
                pending(connection, "replace", now)?
                    .filter(|(_, _, owner)| *owner == Some(device))
                    .map(|(enrollment, _, _)| enrollment)
                    .ok_or(AuthError::NoEnrollment)
            })
            .await
    }

    /// Completes the replacement with a code from the new secret. Devices
    /// stay signed in.
    pub async fn confirm_replace(&self, device: i64, code: &str) -> Result<(), AuthError> {
        let enrollment = self.replace_enrollment(device).await?;
        let mut limiter = self.limiter.lock().await;
        let now = self.now();
        let step = self.check_code(&mut limiter, &enrollment.secret, code, None, now)?;
        let secret = enrollment.secret;
        self.db
            .call(move |connection| {
                let transaction = connection.transaction().map_err(DbError::from)?;
                set_setting(&transaction, "totp_secret", &hex(&secret))?;
                set_setting(&transaction, "totp_last_step", &step.to_string())?;
                transaction.execute("DELETE FROM totp_pending WHERE purpose = 'replace'", [])?;
                transaction.commit()?;
                Ok::<_, AuthError>(())
            })
            .await?;
        limiter.succeeded();
        tracing::info!(device, "TOTP secret replaced");
        Ok(())
    }

    /// `lan-c0d3r totp reset`: removes the secret, every device and the
    /// tunnel's passkeys, turns TOTP over the tunnel back on, and goes back to
    /// first-run setup. Returns how many devices it removed.
    pub async fn reset(&self) -> Result<usize, AuthError> {
        let passgate = self.db.passgate();
        passgate.delete_user_sessions(passkeys::OWNER).await?;
        passgate.delete_user_credentials(passkeys::OWNER).await?;
        self.db
            .call(|connection| {
                let transaction = connection.transaction().map_err(DbError::from)?;
                transaction.execute(
                    // TOTP over the tunnel comes back on: without a secret, nothing
                    // but the setup page may be served (invariant 2).
                    "DELETE FROM settings WHERE name IN \
                     ('totp_secret', 'totp_last_step', 'setup_token_hash', 'tunnel_totp', \
                      'tunnel_unbound_minutes')",
                    [],
                )?;
                transaction.execute("DELETE FROM totp_pending", [])?;
                let devices = transaction.execute("DELETE FROM devices", [])?;
                transaction.execute("DELETE FROM tunnel_passkeys", [])?;
                transaction.commit()?;
                Ok::<_, AuthError>(devices)
            })
            .await
    }

    /// What labels the secret in authenticator apps.
    pub fn otpauth_uri(&self, secret: &[u8]) -> String {
        totp::otpauth_uri(secret, &self.label)
    }
}

/// Notes that `device` was used, once a while.
fn seen(connection: &Connection, device: &mut Device, now: i64) -> Result<(), AuthError> {
    if now - device.last_seen_at >= LAST_SEEN_EVERY {
        connection.execute(
            "UPDATE devices SET last_seen_at = ?2 WHERE id = ?1",
            params![device.id, now],
        )?;
        device.last_seen_at = now;
    }
    Ok(())
}

/// A device name: trimmed, 1 to 60 characters, on one line.
pub fn device_name(name: &str) -> Result<String, AuthError> {
    let name = name.trim();
    if name.is_empty()
        || name.chars().count() > MAX_DEVICE_NAME
        || name.chars().any(char::is_control)
    {
        return Err(AuthError::BadName(
            "a device name is 1 to 60 characters, on one line",
        ));
    }
    Ok(name.to_string())
}

fn create_device(
    connection: &Connection,
    name: &str,
    via: Via,
    now: i64,
) -> Result<SignedIn, AuthError> {
    let nonce = random_hex(32);
    connection.execute(
        "INSERT INTO devices (name, token_hash, via, created_at, last_seen_at) VALUES (?1, ?2, ?3, ?4, ?4)",
        params![name, sha256_hex(nonce.as_bytes()), via.as_str(), now],
    )?;
    let id = connection.last_insert_rowid();
    let key = cookie_key(connection)?;
    let signed = format!("{id}.{nonce}");
    let cookie = format!("{signed}.{}", sign(&key, &signed));
    Ok(SignedIn {
        device: Device {
            id,
            name: name.to_string(),
            via,
            created_at: now,
            last_seen_at: now,
            passkey: false,
            bound: false,
        },
        cookie,
    })
}

/// `<id>.<nonce>.<signature>`, with a hex nonce and signature.
fn parse_cookie(value: &str) -> Option<(i64, &str, &str)> {
    let mut parts = value.split('.');
    let id = parts.next()?.parse::<i64>().ok().filter(|id| *id > 0)?;
    let nonce = parts.next()?;
    let signature = parts.next()?;
    let hex_of =
        |text: &str, len: usize| text.len() == len && text.bytes().all(|b| b.is_ascii_hexdigit());
    (parts.next().is_none() && hex_of(nonce, 64) && hex_of(signature, 64))
        .then_some((id, nonce, signature))
}

fn sign(key: &[u8], text: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes keys of any length");
    mac.update(text.as_bytes());
    hex(&mac.finalize().into_bytes())
}

/// The key that signs device cookies, made the first time it is needed.
fn cookie_key(connection: &Connection) -> Result<Vec<u8>, DbError> {
    if let Some(key) = setting(connection, "cookie_key")?.and_then(|key| unhex(&key)) {
        return Ok(key);
    }
    let key = random_hex(32);
    connection.execute(
        "INSERT OR IGNORE INTO settings (name, value) VALUES ('cookie_key', ?1)",
        [&key],
    )?;
    // Another process may have made one first: use whichever is stored.
    setting(connection, "cookie_key")?
        .and_then(|key| unhex(&key))
        .ok_or(DbError::Corrupt("cookie_key".into()))
}

type Pending = (Enrollment, Option<String>, Option<i64>);

/// The pending enrollment for `purpose`, unless it is too old.
fn pending(connection: &Connection, purpose: &str, now: i64) -> Result<Option<Pending>, DbError> {
    let row = connection
        .query_row(
            "SELECT secret, session_hash, device_id, created_at FROM totp_pending WHERE purpose = ?1",
            [purpose],
            |row| {
                Ok((
                    Enrollment {
                        secret: row.get(0)?,
                        created_at: row.get(3)?,
                    },
                    row.get(1)?,
                    row.get(2)?,
                ))
            },
        )
        .optional()?;
    Ok(row.filter(|(enrollment, _, _): &Pending| now - enrollment.created_at <= PENDING_LIFETIME))
}

pub fn random_hex(bytes: usize) -> String {
    let mut buffer = vec![0u8; bytes];
    getrandom::fill(&mut buffer).expect("the OS random number generator");
    hex(&buffer)
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auth() -> Auth {
        Auth::new(Db::open_in_memory().unwrap(), Clock::default(), "test-gw")
    }

    async fn current_code(auth: &Auth, secret: &[u8]) -> String {
        totp::code(secret, totp::step_at(auth.now()))
    }

    /// Sets up TOTP as the setup page does; returns the secret and the
    /// first device's cookie.
    async fn set_up(auth: &Auth) -> (Vec<u8>, SignedIn) {
        let token = auth.new_setup_token().await.unwrap();
        let session = auth.claim_setup(&token).await.unwrap();
        let secret = auth.setup_enrollment(&session).await.unwrap().secret;
        let code = current_code(auth, &secret).await;
        let signed_in = auth
            .confirm_setup(&session, &code, "phone", Via::Lan)
            .await
            .unwrap();
        (secret, signed_in)
    }

    #[tokio::test]
    async fn setup_link_works_once_and_a_new_one_replaces_it() {
        let auth = auth();
        assert!(!auth.is_set_up().await.unwrap());
        let first = auth.new_setup_token().await.unwrap();
        let second = auth.new_setup_token().await.unwrap();
        assert!(matches!(
            auth.claim_setup(&first).await,
            Err(AuthError::BadSetupLink)
        ));
        let session = auth.claim_setup(&second).await.unwrap();
        assert!(matches!(
            auth.claim_setup(&second).await,
            Err(AuthError::BadSetupLink)
        ));
        // The enrollment is kept for this browser only.
        let secret = auth.setup_enrollment(&session).await.unwrap().secret;
        assert_eq!(secret.len(), totp::SECRET_BYTES);
        assert!(matches!(
            auth.setup_enrollment("other").await,
            Err(AuthError::NoEnrollment)
        ));
        // A wrong code does not complete it.
        let wrong = if current_code(&auth, &secret).await == "000000" {
            "111111"
        } else {
            "000000"
        };
        assert!(matches!(
            auth.confirm_setup(&session, wrong, "phone", Via::Lan).await,
            Err(AuthError::WrongCode { locked_until: None })
        ));
        assert!(!auth.is_set_up().await.unwrap());
        let code = current_code(&auth, &secret).await;
        let signed_in = auth
            .confirm_setup(&session, &code, " phone ", Via::Lan)
            .await
            .unwrap();
        assert_eq!(signed_in.device.name, "phone");
        assert!(auth.is_set_up().await.unwrap());
        // Setup is over.
        assert!(matches!(
            auth.new_setup_token().await,
            Err(AuthError::AlreadySetUp)
        ));
        assert!(matches!(
            auth.setup_enrollment(&session).await,
            Err(AuthError::AlreadySetUp)
        ));
    }

    #[tokio::test]
    async fn an_old_enrollment_is_dropped() {
        let auth = auth();
        let token = auth.new_setup_token().await.unwrap();
        let session = auth.claim_setup(&token).await.unwrap();
        auth.clock().advance(PENDING_LIFETIME + 1);
        assert!(matches!(
            auth.setup_enrollment(&session).await,
            Err(AuthError::NoEnrollment)
        ));
    }

    #[tokio::test]
    async fn codes_are_not_replayed() {
        let auth = auth();
        let (secret, _) = set_up(&auth).await;
        // The step setup used cannot sign in.
        let code = current_code(&auth, &secret).await;
        assert!(matches!(
            auth.sign_in(&code, "laptop", Via::Lan).await,
            Err(AuthError::WrongCode { .. })
        ));
        auth.clock().advance(totp::STEP_SECONDS);
        let code = current_code(&auth, &secret).await;
        auth.sign_in(&code, "laptop", Via::Tunnel).await.unwrap();
        assert!(auth.verify_code(&code).await.is_err());
        auth.clock().advance(totp::STEP_SECONDS);
        auth.verify_code(&current_code(&auth, &secret).await)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn wrong_codes_lock_everyone_out() {
        let auth = auth();
        let (secret, _) = set_up(&auth).await;
        auth.clock().advance(totp::STEP_SECONDS);
        let right = current_code(&auth, &secret).await;
        let wrong = if right == "000000" {
            "111111"
        } else {
            "000000"
        };
        for _ in 0..totp::FREE_FAILURES {
            assert!(matches!(
                auth.verify_code(wrong).await,
                Err(AuthError::WrongCode { locked_until: None })
            ));
        }
        assert!(matches!(
            auth.verify_code(wrong).await,
            Err(AuthError::WrongCode {
                locked_until: Some(_)
            })
        ));
        // Even the right code waits.
        assert!(matches!(
            auth.verify_code(&right).await,
            Err(AuthError::LockedOut { .. })
        ));
        assert!(auth.locked_until().await.is_some());
        auth.clock().advance(totp::FIRST_LOCKOUT_SECONDS);
        auth.verify_code(&current_code(&auth, &secret).await)
            .await
            .unwrap();
        assert!(auth.locked_until().await.is_none());
    }

    #[tokio::test]
    async fn cookies_name_devices_and_revoking_ends_them() {
        let auth = auth();
        let (_, signed_in) = set_up(&auth).await;
        let device = auth.device(&signed_in.cookie).await.unwrap().unwrap();
        assert_eq!(device, signed_in.device);

        // Tampered or made-up cookies name nothing.
        let (id, rest) = signed_in.cookie.split_once('.').unwrap();
        let (nonce, signature) = rest.split_once('.').unwrap();
        let flip = |text: &str| {
            let mut bytes = text.as_bytes().to_vec();
            bytes[0] = if bytes[0] == b'0' { b'1' } else { b'0' };
            String::from_utf8(bytes).unwrap()
        };
        for bad in [
            format!("{id}.{}.{signature}", flip(nonce)),
            format!("{id}.{nonce}.{}", flip(signature)),
            format!("{}.{nonce}.{signature}", id.parse::<i64>().unwrap() + 1),
            format!("{id}.{nonce}"),
            format!("{}.{nonce}.{signature}", "x"),
            String::new(),
        ] {
            assert_eq!(auth.device(&bad).await.unwrap(), None, "{bad}");
        }

        let mut revocations = auth.revocations();
        assert!(auth.revoke(device.id).await.unwrap());
        assert_eq!(revocations.recv().await.unwrap(), device.id);
        assert_eq!(auth.device(&signed_in.cookie).await.unwrap(), None);
        assert!(!auth.revoke(device.id).await.unwrap());
    }

    #[tokio::test]
    async fn last_seen_is_written_now_and_then_and_idle_devices_expire() {
        let auth = auth();
        let (_, signed_in) = set_up(&auth).await;
        let created = signed_in.device.last_seen_at;
        auth.clock().advance(LAST_SEEN_EVERY - 1);
        assert_eq!(
            auth.device(&signed_in.cookie)
                .await
                .unwrap()
                .unwrap()
                .last_seen_at,
            created
        );
        auth.clock().advance(1);
        let seen = auth
            .device(&signed_in.cookie)
            .await
            .unwrap()
            .unwrap()
            .last_seen_at;
        assert_eq!(seen, created + LAST_SEEN_EVERY);
        auth.clock().advance(DEVICE_IDLE_LIMIT + 1);
        assert_eq!(auth.device(&signed_in.cookie).await.unwrap(), None);
        assert!(auth.devices().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn replacing_the_secret_keeps_devices() {
        let auth = auth();
        let (old, signed_in) = set_up(&auth).await;
        let device = signed_in.device.id;
        auth.start_replace(device).await.unwrap();
        let new = auth.replace_enrollment(device).await.unwrap().secret;
        assert_ne!(new, old);
        assert!(matches!(
            auth.replace_enrollment(device + 1).await,
            Err(AuthError::NoEnrollment)
        ));
        // Until confirmed, the old secret is the one.
        auth.clock().advance(totp::STEP_SECONDS);
        auth.verify_code(&current_code(&auth, &old).await)
            .await
            .unwrap();
        auth.confirm_replace(device, &current_code(&auth, &new).await)
            .await
            .unwrap();
        auth.clock().advance(totp::STEP_SECONDS);
        assert!(
            auth.verify_code(&current_code(&auth, &old).await)
                .await
                .is_err()
        );
        auth.clock().advance(totp::STEP_SECONDS);
        auth.verify_code(&current_code(&auth, &new).await)
            .await
            .unwrap();
        assert!(auth.device(&signed_in.cookie).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn reset_goes_back_to_setup() {
        let auth = auth();
        let (_, signed_in) = set_up(&auth).await;
        assert_eq!(auth.reset().await.unwrap(), 1);
        assert!(!auth.is_set_up().await.unwrap());
        assert_eq!(auth.device(&signed_in.cookie).await.unwrap(), None);
        assert!(matches!(
            auth.verify_code("123456").await,
            Err(AuthError::NotSetUp)
        ));
        auth.new_setup_token().await.unwrap();
    }

    #[test]
    fn device_names() {
        assert_eq!(
            device_name("  Safari on iPhone ").unwrap(),
            "Safari on iPhone"
        );
        for bad in ["", "   ", "a\nb", &"x".repeat(61)] {
            assert!(device_name(bad).is_err(), "{bad:?}");
        }
        assert!(device_name(&"ñ".repeat(60)).is_ok());
    }

    #[test]
    fn hex_round_trips() {
        assert_eq!(hex(&[0, 1, 0xab, 0xff]), "0001abff");
        assert_eq!(unhex("0001abff").unwrap(), [0, 1, 0xab, 0xff]);
        assert_eq!(unhex("abc"), None);
        assert_eq!(unhex("zz"), None);
    }
}
