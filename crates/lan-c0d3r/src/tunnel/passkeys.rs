//! Passkey sign-in for the tunnel, checked by passgate (M15, record
//! `2026-12-24.tunnel-passkeys`).
//!
//! Not reachable yet: nothing mounts it, so the tunnel is still protected by
//! TOTP or by its server. The routes, the limits on pending sign-ins and the
//! setting that turns it on come in the next phases.
//!
//! lan-c0d3r has no accounts: every passkey belongs to one fixed user, the
//! gateway's owner. passgate keeps its credentials and sessions in this
//! database, in tables that start with `passgate_`. A passkey only answers to
//! the exact origin it was registered on, so there is one `PassGate` per
//! tunnel address.

use std::future::{Future, ready};
use std::pin::Pin;
use std::sync::Arc;

use passgate::{
    AuthConfig, AuthError, EmailCode, Factor, Mailer, PassGate, SqliteStore, Stores, User,
    UserStore,
};

use crate::auth::Clock;
use crate::db::{Db, DbError, set_setting, setting};
use crate::keys::random_hex;

const TABLES: &str = "passgate_";
/// Signs passgate's short-lived flow cookies: 32 random bytes, as hex.
const SECRET: &str = "passgate_secret";
const COOKIE: &str = "lan-c0d3r-tunnel";
const OWNER: i64 = 1;

pub type Store = Stores<Owner, SqliteStore, SqliteStore>;
pub type Passkeys = PassGate<Store, NoMail>;

/// Passkey sign-in at `origin`, the tunnel's public address
/// (`https://<subdomain>.<domain>`).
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
        .map_err(|error| AuthError::Store(error.to_string()))?;
    let store = SqliteStore::shared(db.shared(), TABLES)?;
    let passkeys = PassGate::new(
        config(origin, secret.into_bytes())?,
        Arc::new(Stores::new(Owner, store.clone(), store)),
        Arc::new(NoMail),
    )?;
    Ok(passkeys.with_clock(Arc::new(clock)))
}

/// A passkey and nothing else: no email codes, passwords, sign-ups, TOTP,
/// API keys or bearer tokens. Sensitive changes keep asking for lan-c0d3r's
/// own TOTP code (security invariant 4).
fn config(origin: &str, secret: Vec<u8>) -> Result<AuthConfig, AuthError> {
    let mut config = AuthConfig::new(origin, "lan-c0d3r", secret)?;
    config.cookie_base_name = COOKIE.into();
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

/// The only user.
pub fn owner() -> User {
    User {
        id: OWNER,
        email: String::new(),
        username: Some("lan-c0d3r".into()),
        disabled: false,
        email_verified_at: 0,
    }
}

impl passgate::Clock for Clock {
    fn now_unix(&self) -> i64 {
        self.now()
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
            Ok(owner())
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
    use rcgen::{KeyPair, PKCS_ECDSA_P256_SHA256, PublicKeyData, SigningKey};
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};

    use super::*;

    const ORIGIN: &str = "https://pi.gate.example.com";

    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

    /// Base64url without padding, as WebAuthn's JSON has it.
    fn b64(bytes: &[u8]) -> String {
        let mut text = String::new();
        for chunk in bytes.chunks(3) {
            let mut group = [0; 4];
            group[1..=chunk.len()].copy_from_slice(chunk);
            let group = u32::from_be_bytes(group);
            for index in 0..=chunk.len() {
                let six = (group >> (18 - 6 * index)) & 63;
                text.push(char::from(ALPHABET[six as usize]));
            }
        }
        text
    }

    fn unb64(value: &Value) -> Vec<u8> {
        let (mut bytes, mut bits, mut held) = (Vec::new(), 0u32, 0);
        for byte in value.as_str().unwrap().bytes() {
            let six = ALPHABET.iter().position(|&c| c == byte).unwrap();
            bits = (bits << 6) | six as u32;
            held += 6;
            if held >= 8 {
                held -= 8;
                bytes.push((bits >> held) as u8);
            }
        }
        bytes
    }

    /// A passkey in software: ES256, no attestation.
    struct Authenticator {
        key: KeyPair,
        id: [u8; 16],
        user: Vec<u8>,
        rp: String,
        uses: u32,
    }

    impl Authenticator {
        fn new() -> Self {
            Self {
                key: KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap(),
                id: [7; 16],
                user: Vec::new(),
                rp: String::new(),
                uses: 0,
            }
        }

        /// `flags`: 0x01 present, 0x04 verified, 0x40 a new credential follows.
        fn data(&self, flags: u8, credential: &[u8]) -> Vec<u8> {
            let mut data = Sha256::digest(self.rp.as_bytes()).to_vec();
            data.push(flags);
            data.extend(self.uses.to_be_bytes());
            data.extend(credential);
            data
        }

        fn response(&self, response: Value) -> Value {
            json!({ "id": b64(&self.id), "rawId": b64(&self.id), "type": "public-key",
                    "response": response, "extensions": {} })
        }

        fn create(&mut self, options: &impl serde::Serialize) -> Value {
            let options = &serde_json::to_value(options).unwrap()["publicKey"];
            self.rp = options["rp"]["id"].as_str().unwrap().into();
            self.user = unb64(&options["user"]["id"]);

            // AAGUID, the id's length, the id and the COSE key.
            let mut credential = vec![0; 16];
            credential.extend((self.id.len() as u16).to_be_bytes());
            credential.extend(self.id);
            let point = self.key.der_bytes();
            assert_eq!((point.len(), point[0]), (65, 4), "an uncompressed point");
            credential.extend([0xa5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 32]);
            credential.extend(&point[1..33]);
            credential.extend([0x22, 0x58, 32]);
            credential.extend(&point[33..]);

            // CBOR: {"fmt": "none", "attStmt": {}, "authData": bytes}.
            let data = self.data(0x45, &credential);
            let mut attestation = b"\xa3\x63fmt\x64none\x67attStmt\xa0\x68authData\x58".to_vec();
            attestation.push(u8::try_from(data.len()).unwrap());
            attestation.extend(data);
            let client = json!({ "type": "webauthn.create", "challenge": options["challenge"],
                                 "origin": ORIGIN, "crossOrigin": false });
            self.response(json!({
                "clientDataJSON": b64(client.to_string().as_bytes()),
                "attestationObject": b64(&attestation),
            }))
        }

        fn get(&mut self, options: &impl serde::Serialize, origin: &str, flags: u8) -> Value {
            let options = &serde_json::to_value(options).unwrap()["publicKey"];
            self.uses += 1;
            let client = json!({ "type": "webauthn.get", "challenge": options["challenge"],
                                 "origin": origin, "crossOrigin": false })
            .to_string();
            let data = self.data(flags, &[]);
            let mut signed = data.clone();
            signed.extend(Sha256::digest(client.as_bytes()));
            self.response(json!({
                "clientDataJSON": b64(client.as_bytes()),
                "authenticatorData": b64(&data),
                "signature": b64(&self.key.sign(&signed).unwrap()),
                "userHandle": b64(&self.user),
            }))
        }
    }

    async fn registered(db: &Db, clock: &Clock) -> (Passkeys, Authenticator) {
        let passkeys = open(db, clock.clone(), ORIGIN).await.unwrap();
        let session = passkeys.start_session(&owner(), None).await.unwrap();
        let (options, ceremony) = passkeys.begin_passkey_register(&owner()).await.unwrap();
        let mut authenticator = Authenticator::new();
        let credential = serde_json::from_value(authenticator.create(&options)).unwrap();
        passkeys
            .finish_passkey_register(&session.session, &owner(), &ceremony, "phone", &credential)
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
        let answer = serde_json::from_value(authenticator.get(&options, ORIGIN, 0x05)).unwrap();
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
            ("https://evil.gate.example.com", 0x05, false),
            (ORIGIN, 0x01, false),
            // Nothing else was wrong with those two.
            (ORIGIN, 0x05, true),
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
