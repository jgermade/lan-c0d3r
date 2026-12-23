//! TOTP (RFC 6238) and the limit on failed codes (STACK.md, security
//! invariant 3).
//!
//! - SHA-1, 6 digits, 30-second steps, one step of tolerance either way. Codes
//!   are compared in constant time.
//! - No replay: a code is accepted only for a step later than the last one
//!   accepted (the caller stores it).
//! - Failures are limited globally, not per address: the first 4 cost
//!   nothing, the 5th locks out for 30 seconds, and each further one doubles
//!   that, up to an hour.

use hmac::{Hmac, KeyInit, Mac};
use sha1::Sha1;

pub const STEP_SECONDS: i64 = 30;
pub const DIGITS: usize = 6;
/// 160 bits, RFC 4226's recommendation.
pub const SECRET_BYTES: usize = 20;
pub const ISSUER: &str = "lan-c0d3r";
/// A public, identical-for-every-installation logo, used only by authenticator
/// apps that support the optional image extension to the Key URI format.
pub const LOGO_URL: &str = "https://jgermade.github.io/lan-c0d3r/logo.png";

/// Failures that cost nothing; the next one locks out.
pub const FREE_FAILURES: u32 = 4;
pub const FIRST_LOCKOUT_SECONDS: i64 = 30;
pub const MAX_LOCKOUT_SECONDS: i64 = 3600;

/// A new random secret.
pub fn generate_secret() -> Vec<u8> {
    let mut secret = vec![0u8; SECRET_BYTES];
    getrandom::fill(&mut secret).expect("the OS random number generator");
    secret
}

/// The 30-second step `unix` (seconds) falls in.
pub fn step_at(unix: i64) -> i64 {
    unix.div_euclid(STEP_SECONDS)
}

/// The code for `step` (RFC 4226's HOTP with the step as the counter).
pub fn code(secret: &[u8], step: i64) -> String {
    let mut mac = Hmac::<Sha1>::new_from_slice(secret).expect("HMAC takes keys of any length");
    mac.update(&(step as u64).to_be_bytes());
    let digest = mac.finalize().into_bytes();
    let offset = (digest[digest.len() - 1] & 0x0f) as usize;
    let value = u32::from_be_bytes([
        digest[offset] & 0x7f,
        digest[offset + 1],
        digest[offset + 2],
        digest[offset + 3],
    ]);
    format!(
        "{:0width$}",
        value % 10u32.pow(DIGITS as u32),
        width = DIGITS
    )
}

/// Whether `code` looks like a code at all: 6 digits.
pub fn is_well_formed(code: &str) -> bool {
    code.len() == DIGITS && code.bytes().all(|b| b.is_ascii_digit())
}

/// The latest step, within one step of `now` either way and later than
/// `last_used`, that `code` is valid for.
pub fn accepted_step(secret: &[u8], code: &str, now: i64, last_used: Option<i64>) -> Option<i64> {
    if !is_well_formed(code) {
        return None;
    }
    let current = step_at(now);
    let mut found = None;
    // All three are computed and compared, whatever matches, so the time
    // taken says nothing about which one did.
    for step in [current - 1, current, current + 1] {
        let matches = constant_time_eq(self::code(secret, step).as_bytes(), code.as_bytes());
        if matches && last_used.is_none_or(|last| step > last) {
            found = Some(step);
        }
    }
    found
}

/// Compares two byte strings in time that depends only on their lengths.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let difference = a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y));
    std::hint::black_box(difference) == 0
}

/// RFC 4648 base32, without padding: how authenticator apps take secrets.
pub fn base32(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut out = String::with_capacity(bytes.len().div_ceil(5) * 8);
    let mut buffer: u32 = 0;
    let mut bits = 0;
    for &byte in bytes {
        buffer = (buffer << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHABET[((buffer >> bits) & 31) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(ALPHABET[((buffer << (5 - bits)) & 31) as usize] as char);
    }
    out
}

/// The `otpauth://` URI an authenticator app reads (from the QR code, or
/// pasted). `label` tells this gateway from others in the app.
pub fn otpauth_uri(secret: &[u8], label: &str) -> String {
    format!(
        "otpauth://totp/{issuer}:{label}?secret={secret}&issuer={issuer}&algorithm=SHA1&digits={DIGITS}&period={STEP_SECONDS}&image={image}",
        issuer = ISSUER,
        label = percent_encode(label),
        secret = base32(secret),
        image = percent_encode(LOGO_URL),
    )
}

fn percent_encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// `text` as a QR code, in SVG.
pub fn qr_svg(text: &str) -> String {
    let code = qrcode::QrCode::with_error_correction_level(text, qrcode::EcLevel::M)
        .expect("an otpauth URI fits in a QR code");
    code.render::<qrcode::render::svg::Color>()
        .min_dimensions(240, 240)
        .quiet_zone(true)
        .build()
}

/// The global limit on failed codes. It lives in memory: a restart clears
/// it, which an attacker cannot cause from outside.
#[derive(Debug, Default)]
pub struct Limiter {
    failures: u32,
    locked_until: Option<i64>,
}

impl Limiter {
    /// `Err(until)` while locked out (Unix seconds).
    pub fn check(&self, now: i64) -> Result<(), i64> {
        match self.locked_until {
            Some(until) if now < until => Err(until),
            _ => Ok(()),
        }
    }

    /// Counts a failure; returns the lockout it starts, if any.
    pub fn failed(&mut self, now: i64) -> Option<i64> {
        self.failures = self.failures.saturating_add(1);
        let over = self.failures.checked_sub(FREE_FAILURES + 1)?;
        let seconds = FIRST_LOCKOUT_SECONDS
            .checked_shl(over.min(32))
            .unwrap_or(MAX_LOCKOUT_SECONDS)
            .min(MAX_LOCKOUT_SECONDS);
        let until = now + seconds;
        self.locked_until = Some(until);
        Some(until)
    }

    pub fn succeeded(&mut self) {
        self.failures = 0;
        self.locked_until = None;
    }

    pub fn failures(&self) -> u32 {
        self.failures
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 6238, appendix B: the SHA-1 secret and its 8-digit codes, of
    /// which TOTP's 6 digits are the last 6.
    #[test]
    fn rfc_6238_test_vectors() {
        let secret = b"12345678901234567890";
        for (time, eight_digits) in [
            (59, "94287082"),
            (1_111_111_109, "07081804"),
            (1_111_111_111, "14050471"),
            (1_234_567_890, "89005924"),
            (2_000_000_000, "69279037"),
            (20_000_000_000, "65353130"),
        ] {
            assert_eq!(code(secret, step_at(time)), eight_digits[2..], "at {time}");
        }
    }

    #[test]
    fn one_step_either_way_and_no_replay() {
        let secret = generate_secret();
        let now = 1_000_000_020; // step 33333334
        let current = step_at(now);
        for step in [current - 1, current, current + 1] {
            assert_eq!(
                accepted_step(&secret, &code(&secret, step), now, None),
                Some(step)
            );
        }
        for step in [current - 2, current + 2] {
            assert_eq!(
                accepted_step(&secret, &code(&secret, step), now, None),
                None
            );
        }
        // Once a step is used, it and earlier ones are refused.
        let now_code = code(&secret, current);
        assert_eq!(accepted_step(&secret, &now_code, now, Some(current)), None);
        assert_eq!(
            accepted_step(&secret, &now_code, now, Some(current - 1)),
            Some(current)
        );
        let next = code(&secret, current + 1);
        assert_eq!(
            accepted_step(&secret, &next, now, Some(current)),
            Some(current + 1)
        );
        // Not a code at all.
        for bad in ["", "12345", "1234567", "12345a", " 12345", "١٢٣٤٥٦"] {
            assert_eq!(accepted_step(&secret, bad, now, None), None, "{bad:?}");
        }
    }

    #[test]
    fn constant_time_comparison() {
        assert!(constant_time_eq(b"123456", b"123456"));
        assert!(!constant_time_eq(b"123456", b"123457"));
        assert!(!constant_time_eq(b"12345", b"123456"));
        assert!(constant_time_eq(b"", b""));
    }

    #[test]
    fn base32_and_the_uri() {
        // RFC 4648, section 10 (without padding).
        for (input, output) in [
            ("", ""),
            ("f", "MY"),
            ("fo", "MZXQ"),
            ("foo", "MZXW6"),
            ("foob", "MZXW6YQ"),
            ("fooba", "MZXW6YTB"),
            ("foobar", "MZXW6YTBOI"),
        ] {
            assert_eq!(base32(input.as_bytes()), output);
        }
        assert_eq!(base32(&generate_secret()).len(), 32);
        assert_eq!(
            otpauth_uri(b"12345678901234567890", "pi gw"),
            "otpauth://totp/lan-c0d3r:pi%20gw?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ\
             &issuer=lan-c0d3r&algorithm=SHA1&digits=6&period=30\
             &image=https%3A%2F%2Fjgermade.github.io%2Flan-c0d3r%2Flogo.png"
        );
    }

    #[test]
    fn the_qr_code_is_svg() {
        let svg = qr_svg(&otpauth_uri(&generate_secret(), "gw"));
        assert!(svg.starts_with("<?xml"), "{}", &svg[..40]);
        assert!(svg.contains("<svg") && svg.ends_with("</svg>"));
        assert!(!svg.contains("<script"));
    }

    #[test]
    fn failures_lock_out_longer_each_time() {
        let mut limiter = Limiter::default();
        let now = 1000;
        for _ in 0..FREE_FAILURES {
            assert_eq!(limiter.failed(now), None);
            assert!(limiter.check(now).is_ok());
        }
        assert_eq!(limiter.failed(now), Some(now + 30));
        assert_eq!(limiter.check(now + 29), Err(now + 30));
        assert!(limiter.check(now + 30).is_ok());
        let lockouts: Vec<i64> = (0..10)
            .map(|_| limiter.failed(now).unwrap() - now)
            .collect();
        assert_eq!(
            lockouts,
            [60, 120, 240, 480, 960, 1920, 3600, 3600, 3600, 3600]
        );
        for _ in 0..100 {
            limiter.failed(now);
        }
        assert_eq!(limiter.check(now), Err(now + MAX_LOCKOUT_SECONDS));
        limiter.succeeded();
        assert!(limiter.check(now).is_ok());
        assert_eq!(limiter.failures(), 0);
        assert_eq!(limiter.failed(now), None);
    }
}
