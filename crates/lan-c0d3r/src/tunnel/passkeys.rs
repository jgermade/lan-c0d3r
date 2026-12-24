//! Passkey sign-in for the tunnel, checked by passgate (M15, record
//! `2026-12-24.tunnel-passkeys`). `web::tunnel_passkeys` has its routes.
//!
//! lan-c0d3r has no accounts: every passkey belongs to one fixed user, the
//! gateway's owner. passgate keeps its credentials and sessions in this
//! database, in tables that start with `passgate_`. A passkey only answers to
//! the exact origin it was registered on, so there is one `PassGate` per
//! tunnel address, and `tunnel_passkeys` says at which address each works.
//!
//! A session made with a passkey is also a device (`Auth::add_passkey_device`),
//! so whatever watches devices, such as an open terminal, ends with it. Only
//! that pair signs in: a session without its device is worth nothing.

use std::collections::VecDeque;
use std::future::{Future, ready};
use std::pin::Pin;
use std::sync::Arc;

use passgate::{
    AuthConfig, AuthError, CredentialStore, EmailCode, EphemeralStore, Factor, Mailer,
    MemoryEphemeral, PassGate, PasskeyRecord, SessionStore, SqliteStore, StartedSession, Stores,
    User, UserStore,
};
use rusqlite::params;
use webauthn_rs::prelude::{
    CreationChallengeResponse, PublicKeyCredential, RegisterPublicKeyCredential,
};

use crate::auth::Clock;
use crate::db::{Db, DbError, set_setting, setting};
use crate::keys::random_hex;

/// Signs passgate's short-lived flow cookies: 32 random bytes, as hex.
const SECRET: &str = "passgate_secret";
/// The session cookie, without the `__Host-` passgate adds.
const COOKIE_BASE: &str = "lan-c0d3r-tunnel";
/// The session cookie of a browser that signed in with a passkey.
pub const COOKIE: &str = "__Host-lan-c0d3r-tunnel";
/// Where browsers with device-bound sessions (DBSC) bind one, and renew it.
pub const BIND_PATH: &str = "/api/auth/dbsc/register";
pub const RENEW_PATH: &str = "/api/auth/dbsc/refresh";
/// The one user's id in passgate's tables.
pub const OWNER: i64 = 1;
/// The most passkeys the gateway keeps.
pub const MAX_PASSKEYS: usize = 20;
/// The most sign-ins that wait for their passkey at once. Strangers can start
/// them, so the oldest gives way to the newest: a flood costs a few megabytes
/// and never closes the door to the owner.
const MAX_PENDING: usize = 4096;

pub type Store = Stores<Owner, SqliteStore, SqliteStore>;
pub type Passkeys = PassGate<Store, NoMail>;

type AtOrigin = (String, Arc<Passkeys>);

/// The `PassGate` of the tunnel's address, made when it is first needed.
#[derive(Clone)]
pub struct Gate {
    db: Db,
    clock: Clock,
    current: Arc<tokio::sync::Mutex<Option<AtOrigin>>>,
}

impl Gate {
    pub fn new(db: Db, clock: Clock) -> Self {
        Gate {
            db,
            clock,
            current: Arc::default(),
        }
    }

    /// Passkey sign-in at `origin`, the tunnel's public address.
    pub async fn at(&self, origin: &str) -> Result<Arc<Passkeys>, AuthError> {
        let mut current = self.current.lock().await;
        if let Some((known, passkeys)) = &*current
            && known == origin
        {
            return Ok(Arc::clone(passkeys));
        }
        let passkeys = Arc::new(open(&self.db, self.clock.clone(), origin).await?);
        *current = Some((origin.to_string(), Arc::clone(&passkeys)));
        Ok(passkeys)
    }
}

/// Passkey sign-in at `origin` (`https://<subdomain>.<domain>`).
pub async fn open(db: &Db, clock: Clock, origin: &str) -> Result<Passkeys, AuthError> {
    let secret = db
        .call(|connection| {
            if let Some(secret) = setting(connection, SECRET)? {
                return Ok(secret);
            }
            let secret = random_hex(32);
            set_setting(connection, SECRET, &secret)?;
            Ok::<_, DbError>(secret)
        })
        .await
        .map_err(store_error)?;
    let store = db.passgate().clone();
    let passkeys = PassGate::new(
        config(origin, secret.into_bytes())?,
        Arc::new(Stores::new(Owner, store.clone(), store)),
        Arc::new(NoMail),
    )?;
    Ok(passkeys
        .with_clock(Arc::new(clock))
        .with_ephemeral(Arc::new(Pending::default())))
}

fn store_error(error: DbError) -> AuthError {
    AuthError::Store(error.to_string())
}

/// A passkey and nothing else: no email codes, passwords, sign-ups, TOTP,
/// API keys or bearer tokens. Sensitive changes keep asking for lan-c0d3r's
/// own TOTP code (security invariant 4).
fn config(origin: &str, secret: Vec<u8>) -> Result<AuthConfig, AuthError> {
    let mut config = AuthConfig::new(origin, "lan-c0d3r", secret)?;
    config.cookie_base_name = COOKIE_BASE.into();
    config.dbsc_register_path = BIND_PATH.into();
    config.dbsc_refresh_path = RENEW_PATH.into();
    config.primary_factors = vec![Factor::Passkey];
    config.second_factors = Vec::new();
    config.step_up_factors = vec![Factor::Passkey];
    config.allow_email_identifier = false;
    // passgate requires one kind of identifier; no enabled factor asks for it.
    config.allow_username_identifier = true;
    config.allow_password_signup = false;
    config.auto_create_users = false;
    config.api_keys = false;
    config.bearer_sessions = false;
    Ok(config)
}

/// Asks for a passkey the browser finds by itself: signing in names none.
/// passgate 0.3 leaves webauthn-rs asking for the opposite, and a security
/// key then registers one that never signs in.
pub fn discoverable(options: &mut CreationChallengeResponse) {
    if let Some(selection) = &mut options.public_key.authenticator_selection {
        selection.require_resident_key = true;
        selection.resident_key = serde_json::from_value("required".into()).unwrap_or_default();
    }
}

/// The only user. Password managers show `label`.
pub fn owner(label: &str) -> User {
    User {
        id: OWNER,
        email: String::new(),
        username: Some(label.into()),
        disabled: false,
        email_verified_at: 0,
    }
}

/// The passkeys that work at `origin`, oldest first.
pub async fn list(db: &Db, origin: &str) -> Result<Vec<PasskeyRecord>, AuthError> {
    let origin = origin.to_string();
    let ids = db
        .call(move |connection| {
            let ids = connection
                .prepare("SELECT id FROM tunnel_passkeys WHERE origin = ?1")?
                .query_map([origin], |row| row.get(0))?
                .collect::<Result<Vec<i64>, _>>()?;
            Ok::<_, DbError>(ids)
        })
        .await
        .map_err(store_error)?;
    let mut passkeys = db.passgate().passkeys_by_user(OWNER).await?;
    passkeys.retain(|passkey| ids.contains(&passkey.id));
    Ok(passkeys)
}

/// Whether a passkey has signed in at `origin`.
pub async fn proven(db: &Db, origin: &str) -> Result<bool, crate::auth::AuthError> {
    Ok(list(db, origin).await?.iter().any(signed_in))
}

/// Whether `passkey` was ever used to sign in.
pub fn signed_in(passkey: &PasskeyRecord) -> bool {
    passkey.last_used_at > 0
}

/// Stores the passkey a registration ceremony made at `origin`.
pub async fn register(
    db: &Db,
    passkeys: &Passkeys,
    origin: &str,
    ceremony: &str,
    name: &str,
    credential: &RegisterPublicKeyCredential,
) -> Result<PasskeyRecord, AuthError> {
    // passgate ties a registration to a session of its own. The caller may
    // have signed in with a code, so it gets one that ends here.
    let user = owner("");
    let session = passkeys.start_session(&user, None).await?.session;
    let made = passkeys
        .finish_passkey_register(&session, &user, ceremony, name, credential)
        .await;
    let session = match &made {
        Ok((_, _, rotated)) => &rotated.id,
        Err(_) => &session.id,
    };
    db.passgate().delete_session(session).await?;
    let (passkey, _, _) = made?;

    let (id, origin) = (passkey.id, origin.to_string());
    let kept = db
        .call(move |connection| {
            connection.execute(
                "INSERT INTO tunnel_passkeys (id, origin) VALUES (?1, ?2)",
                params![id, origin],
            )?;
            Ok::<_, DbError>(())
        })
        .await;
    if let Err(error) = kept {
        db.passgate().delete_passkey(OWNER, id).await?;
        return Err(store_error(error));
    }
    Ok(passkey)
}

/// Finishes a sign-in at `origin`: the session, and the passkey's id.
pub async fn sign_in(
    db: &Db,
    passkeys: &Passkeys,
    origin: &str,
    ceremony: &str,
    credential: &PublicKeyCredential,
) -> Result<(StartedSession, i64), AuthError> {
    let used = list(db, origin)
        .await?
        .into_iter()
        .find(|passkey| passkey.credential_id == credential.raw_id.as_ref() as &[u8])
        .ok_or(AuthError::Unauthenticated)?;
    let started = passkeys
        .finish_passkey_login(ceremony, credential, None)
        .await?;
    Ok((started, used.id))
}

impl passgate::Clock for Clock {
    fn now_unix(&self) -> i64 {
        self.now()
    }
}

/// passgate's short-lived state, in memory, with at most `MAX_PENDING`
/// ceremonies.
#[derive(Default)]
struct Pending {
    kept: MemoryEphemeral,
    /// The ceremonies' keys, oldest first; some are over already.
    ceremonies: std::sync::Mutex<VecDeque<String>>,
}

impl Pending {
    /// Counts the ceremony `key`; gives the one it pushes out.
    fn admit(&self, key: &str) -> Option<String> {
        if !key.starts_with("ceremony:") {
            return None;
        }
        let mut ceremonies = self
            .ceremonies
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        ceremonies.push_back(key.to_string());
        (ceremonies.len() > MAX_PENDING)
            .then(|| ceremonies.pop_front())
            .flatten()
    }
}

impl EphemeralStore for Pending {
    fn put<'a, 'b, 'r>(
        &'a self,
        key: &'b str,
        value: Vec<u8>,
        now_unix: i64,
        expires_unix: i64,
    ) -> Answer<'r, ()>
    where
        'a: 'r,
        'b: 'r,
        Self: 'r,
    {
        Box::pin(async move {
            if let Some(oldest) = self.admit(key) {
                self.kept.clear(&oldest).await?;
            }
            self.kept.put(key, value, now_unix, expires_unix).await
        })
    }

    fn put_new<'a, 'b, 'r>(
        &'a self,
        key: &'b str,
        value: Vec<u8>,
        now_unix: i64,
        expires_unix: i64,
    ) -> Answer<'r, bool>
    where
        'a: 'r,
        'b: 'r,
        Self: 'r,
    {
        self.kept.put_new(key, value, now_unix, expires_unix)
    }

    fn take<'a, 'b, 'r>(&'a self, key: &'b str, now_unix: i64) -> Answer<'r, Option<Vec<u8>>>
    where
        'a: 'r,
        'b: 'r,
        Self: 'r,
    {
        self.kept.take(key, now_unix)
    }

    fn hits<'a, 'b, 'r>(
        &'a self,
        key: &'b str,
        now_unix: i64,
        window_secs: i64,
    ) -> Answer<'r, usize>
    where
        'a: 'r,
        'b: 'r,
        Self: 'r,
    {
        self.kept.hits(key, now_unix, window_secs)
    }

    fn hit<'a, 'b, 'r>(
        &'a self,
        key: &'b str,
        now_unix: i64,
        window_secs: i64,
        max: usize,
    ) -> Answer<'r, bool>
    where
        'a: 'r,
        'b: 'r,
        Self: 'r,
    {
        self.kept.hit(key, now_unix, window_secs, max)
    }

    fn clear<'a, 'b, 'r>(&'a self, key: &'b str) -> Answer<'r, ()>
    where
        'a: 'r,
        'b: 'r,
        Self: 'r,
    {
        self.kept.clear(key)
    }
}

/// What passgate's `async_trait` methods return, written out so that
/// `async-trait` is not a dependency of this crate.
type Answer<'a, T> = Pin<Box<dyn Future<Output = Result<T, AuthError>> + Send + 'a>>;

fn answer<'a, T: Send + 'a>(result: Result<T, AuthError>) -> Answer<'a, T> {
    Box::pin(ready(result))
}

fn refused<'a, T: Send + 'a>() -> Answer<'a, T> {
    answer(Err(AuthError::Forbidden("there are no accounts".into())))
}

/// The user store: one user, who cannot be changed, and no sign-ups.
#[derive(Clone, Copy, Debug)]
pub struct Owner;

impl UserStore for Owner {
    fn user_by_id<'a, 'r>(&'a self, id: i64) -> Answer<'r, User>
    where
        'a: 'r,
        Self: 'r,
    {
        answer(if id == OWNER {
            Ok(owner(""))
        } else {
            Err(AuthError::NotFound)
        })
    }

    fn user_by_email<'a, 'b, 'r>(&'a self, _email: &'b str) -> Answer<'r, User>
    where
        'a: 'r,
        'b: 'r,
        Self: 'r,
    {
        answer(Err(AuthError::NotFound))
    }

    fn user_by_username<'a, 'b, 'r>(&'a self, _username: &'b str) -> Answer<'r, User>
    where
        'a: 'r,
        'b: 'r,
        Self: 'r,
    {
        answer(Err(AuthError::NotFound))
    }

    fn create_user<'a, 'b, 'c, 'r>(
        &'a self,
        _email: Option<&'b str>,
        _username: Option<&'c str>,
        _email_verified_at: i64,
        _now_unix: i64,
    ) -> Answer<'r, User>
    where
        'a: 'r,
        'b: 'r,
        'c: 'r,
        Self: 'r,
    {
        refused()
    }

    fn mark_email_verified<'a, 'r>(&'a self, _user_id: i64, _now_unix: i64) -> Answer<'r, User>
    where
        'a: 'r,
        Self: 'r,
    {
        refused()
    }

    fn set_user_email<'a, 'b, 'r>(
        &'a self,
        _user_id: i64,
        _email: &'b str,
        _verified_at: i64,
    ) -> Answer<'r, User>
    where
        'a: 'r,
        'b: 'r,
        Self: 'r,
    {
        refused()
    }
}

/// passgate needs a mailer; no email factor is enabled, so it never sends.
#[derive(Clone, Copy, Debug)]
pub struct NoMail;

impl Mailer for NoMail {
    fn send_code<'a, 'r>(&'a self, _code: EmailCode) -> Answer<'r, ()>
    where
        'a: 'r,
        Self: 'r,
    {
        refused()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Shared with the tests over HTTP.
    mod authenticator {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/common/authenticator.rs"
        ));
    }
    use authenticator::{Authenticator, VERIFIED};

    const ORIGIN: &str = "https://pi.gate.example.com";

    async fn registered(db: &Db, clock: &Clock) -> (Passkeys, Authenticator) {
        let passkeys = open(db, clock.clone(), ORIGIN).await.unwrap();
        let session = passkeys.start_session(&owner("test"), None).await.unwrap();
        let (mut options, ceremony) = passkeys
            .begin_passkey_register(&owner("test"))
            .await
            .unwrap();
        discoverable(&mut options);
        let mut authenticator = Authenticator::new();
        let credential = serde_json::from_value(authenticator.create(&options, ORIGIN)).unwrap();
        passkeys
            .finish_passkey_register(
                &session.session,
                &owner("test"),
                &ceremony,
                "phone",
                &credential,
            )
            .await
            .unwrap();
        (passkeys, authenticator)
    }

    #[tokio::test]
    async fn a_passkey_signs_in_once_per_challenge_and_survives_a_restart() {
        let db = Db::open_in_memory().unwrap();
        let clock = Clock::default();
        let (passkeys, mut authenticator) = registered(&db, &clock).await;
        drop(passkeys);

        // As after a restart: the database is all that is left.
        let passkeys = open(&db, clock.clone(), ORIGIN).await.unwrap();
        let (options, ceremony) = passkeys.begin_passkey_login().await.unwrap();
        let answer = serde_json::from_value(authenticator.get(&options, ORIGIN, VERIFIED)).unwrap();
        let started = passkeys
            .finish_passkey_login(&ceremony, &answer, None)
            .await
            .unwrap();
        let (session, user) = passkeys
            .authenticate_cookie(&started.cookie_token)
            .await
            .unwrap();
        assert_eq!((session.id, user.id), (started.session.id, OWNER));

        // The same answer again: refused.
        assert!(
            passkeys
                .finish_passkey_login(&ceremony, &answer, None)
                .await
                .is_err()
        );

        // A day without use ends the session.
        clock.advance(24 * 60 * 60 + 1);
        assert!(
            passkeys
                .authenticate_cookie(&started.cookie_token)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn another_origin_or_an_unverified_user_is_refused() {
        let db = Db::open_in_memory().unwrap();
        let (passkeys, mut authenticator) = registered(&db, &Clock::default()).await;
        for (origin, flags, accepted) in [
            ("https://evil.gate.example.com", VERIFIED, false),
            (ORIGIN, 0x01, false),
            // Nothing else was wrong with those two.
            (ORIGIN, VERIFIED, true),
        ] {
            let (options, ceremony) = passkeys.begin_passkey_login().await.unwrap();
            let answer = serde_json::from_value(authenticator.get(&options, origin, flags));
            let result = passkeys
                .finish_passkey_login(&ceremony, &answer.unwrap(), None)
                .await;
            assert_eq!(result.is_ok(), accepted, "{origin} {flags}");
        }
    }

    #[tokio::test]
    async fn a_session_in_use_ends_after_a_week() {
        let db = Db::open_in_memory().unwrap();
        let clock = Clock::default();
        let passkeys = open(&db, clock.clone(), ORIGIN).await.unwrap();
        let token = passkeys
            .start_session(&owner("test"), None)
            .await
            .unwrap()
            .cookie_token;
        // Every six minutes, for a week.
        for step in 1..7 * 24 * 10 {
            clock.advance(6 * 60);
            let live = passkeys.authenticate_cookie(&token).await;
            assert!(live.is_ok(), "{step}");
        }
        clock.advance(6 * 60);
        assert!(passkeys.authenticate_cookie(&token).await.is_err());
    }

    #[tokio::test]
    async fn a_flood_of_sign_ins_is_bounded_and_the_newest_still_works() {
        let db = Db::open_in_memory().unwrap();
        let (passkeys, mut authenticator) = registered(&db, &Clock::default()).await;
        let store = Arc::new(Pending::default());
        let passkeys = passkeys.with_ephemeral(store.clone());

        let (first, first_ceremony) = passkeys.begin_passkey_login().await.unwrap();
        for _ in 0..MAX_PENDING {
            passkeys.begin_passkey_login().await.unwrap();
        }
        assert_eq!(store.ceremonies.lock().unwrap().len(), MAX_PENDING);
        let answer = serde_json::from_value(authenticator.get(&first, ORIGIN, VERIFIED)).unwrap();
        assert!(
            passkeys
                .finish_passkey_login(&first_ceremony, &answer, None)
                .await
                .is_err(),
            "the oldest gave way"
        );

        let (options, ceremony) = passkeys.begin_passkey_login().await.unwrap();
        let answer = serde_json::from_value(authenticator.get(&options, ORIGIN, VERIFIED)).unwrap();
        passkeys
            .finish_passkey_login(&ceremony, &answer, None)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn there_is_no_other_way_in() {
        let db = Db::open_in_memory().unwrap();
        let passkeys = open(&db, Clock::default(), ORIGIN).await.unwrap();
        assert!(passkeys.login_totp("000000", "-", None).await.is_err());
        assert!(
            passkeys
                .login_password("lan-c0d3r", "x", "-", None)
                .await
                .is_err()
        );
        assert!(
            passkeys
                .start_email_login("a@example.com", "-", None)
                .await
                .is_err()
        );
        assert!(Owner.create_user(None, Some("x"), 0, 0).await.is_err());
        assert!(Owner.user_by_id(2).await.is_err());
        // passgate's tables leave this database's own version alone.
        assert_eq!(
            db.schema_version().await.unwrap(),
            crate::db::latest_version()
        );
    }
}
