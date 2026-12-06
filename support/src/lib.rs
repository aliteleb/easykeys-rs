//! Shared by both sides: signing every message with the session's secret, and
//! the session code the tester pastes.
//!
//! Every request and every reply carries X-Ts (unix seconds) and X-Sig
//! (HMAC-SHA256 of "ts\npath\nbody"). Without the secret nobody can give the
//! tester's PC a command or pass for it.

use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64URL;
pub use base64::Engine;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use std::time::{SystemTime, UNIX_EPOCH};

pub use base64::engine::general_purpose::STANDARD as B64;

/// How far a message's time may be from now.
pub const SKEW: i64 = 300;
/// How long one poll waits for work before answering "nothing".
pub const POLL_SECS: u64 = 25;

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn mac(key: &[u8], ts: i64, path: &str, body: &str) -> Hmac<Sha256> {
    let mut m = Hmac::<Sha256>::new_from_slice(key).expect("key");
    m.update(format!("{ts}\n{path}\n").as_bytes());
    m.update(body.as_bytes());
    m
}

pub fn sign(key: &[u8], ts: i64, path: &str, body: &str) -> String {
    mac(key, ts, path, body).finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect()
}

pub fn verify(key: &[u8], ts: i64, path: &str, body: &str, sig: &str, now: i64) -> bool {
    if (now - ts).abs() > SKEW || sig.len() != 64 {
        return false;
    }
    let Some(raw) = (0..32).map(|i| u8::from_str_radix(sig.get(i * 2..i * 2 + 2)?, 16).ok()).collect::<Option<Vec<u8>>>() else {
        return false;
    };
    mac(key, ts, path, body).verify_slice(&raw).is_ok()
}

pub fn random_key() -> Vec<u8> {
    let mut k = vec![0u8; 32];
    getrandom::getrandom(&mut k).expect("random");
    k
}

/// "IFS1.<url>.<key>", both base64url.
pub fn make_code(url: &str, key: &[u8]) -> String {
    format!("IFS1.{}.{}", B64URL.encode(url), B64URL.encode(key))
}

pub fn read_code(code: &str) -> Option<(String, Vec<u8>)> {
    let mut parts = code.trim().split('.');
    if parts.next()? != "IFS1" {
        return None;
    }
    let url = String::from_utf8(B64URL.decode(parts.next()?).ok()?).ok()?;
    let key = B64URL.decode(parts.next()?).ok()?;
    (url.starts_with("https://") && key.len() == 32).then_some((url, key))
}

#[cfg(test)]
mod tests {
    #[test]
    fn signs_and_checks() {
        let k = super::random_key();
        let s = super::sign(&k, 100, "/a/poll", "{}");
        assert!(super::verify(&k, 100, "/a/poll", "{}", &s, 120));
        assert!(!super::verify(&k, 100, "/a/poll", "{ }", &s, 120));
        assert!(!super::verify(&k, 100, "/c/job", "{}", &s, 120));
        assert!(!super::verify(&k, 100, "/a/poll", "{}", &s, 1000));
        let code = super::make_code("https://x.trycloudflare.com", &k);
        assert_eq!(super::read_code(&code), Some(("https://x.trycloudflare.com".into(), k)));
    }
}
