//! Authentication and payloads for the management request on Ruvent.

use ring::{digest, hmac};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const TIMEOUT: Duration = Duration::from_secs(10);
const VALID_MS: u64 = 10_000;
const DOMAIN: &[u8] = b"apibond/config-reload/v1";

pub struct ReloadKey(hmac::Key);

impl ReloadKey {
    pub fn new(token: &str) -> Result<Self, String> {
        if token.is_empty() || !token.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err("APIBOND_ADMIN_TOKEN must be printable ASCII without spaces".into());
        }
        Ok(Self(hmac::Key::new(hmac::HMAC_SHA256, token.as_bytes())))
    }

    pub fn authenticates(&self, token: &str) -> bool {
        let supplied = hmac::Key::new(hmac::HMAC_SHA256, token.as_bytes());
        hmac::verify(&self.0, DOMAIN, hmac::sign(&supplied, DOMAIN).as_ref()).is_ok()
    }

    pub fn issue(&self, channel: [u8; 16], config: [u8; 32], now: u64) -> Vec<u8> {
        let expires = now.saturating_add(VALID_MS);
        let mut message = expires.to_be_bytes().to_vec();
        message.extend_from_slice(&config);
        let tag = hmac::sign(&self.0, &signed_bytes(channel, &message));
        message.extend_from_slice(tag.as_ref());
        message
    }

    pub fn verify(&self, channel: [u8; 16], payload: &[u8], now: u64) -> Option<[u8; 32]> {
        let payload: &[u8; 72] = payload.try_into().ok()?;
        hmac::verify(&self.0, &signed_bytes(channel, &payload[..40]), &payload[40..]).ok()?;
        let expires = u64::from_be_bytes(payload[..8].try_into().ok()?);
        if expires <= now || expires - now > VALID_MS {
            return None;
        }
        payload[8..40].try_into().ok()
    }
}

fn signed_bytes(channel: [u8; 16], payload: &[u8]) -> Vec<u8> {
    [DOMAIN, &channel, payload].concat()
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

pub fn fingerprint(bytes: &[u8]) -> [u8; 32] {
    digest::digest(&digest::SHA256, bytes).as_ref().try_into().expect("SHA-256 length")
}

#[derive(Deserialize, Serialize)]
pub struct ReloadReply {
    pub status: u16,
    pub body: Value,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reload_grant_is_bound_to_channel_config_and_deadline() {
        let key = ReloadKey::new("secret").unwrap();
        let other = ReloadKey::new("different").unwrap();
        let fingerprint = fingerprint(b"configuration");
        let payload = key.issue([1; 16], fingerprint, 500);
        assert_eq!(key.verify([1; 16], &payload, 501), Some(fingerprint));
        assert_eq!(key.verify([2; 16], &payload, 501), None);
        assert_eq!(key.verify([1; 16], &payload, 10500), None);
        assert_eq!(other.verify([1; 16], &payload, 501), None);
        let mut changed = payload;
        changed[12] ^= 1;
        assert_eq!(key.verify([1; 16], &changed, 501), None);
    }
}
