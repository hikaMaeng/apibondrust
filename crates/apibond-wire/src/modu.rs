//! The worker receives a per-call proof. Only the local bridge receives the token.
use ring::hmac;

pub const TOKEN: &str = "x-modu-token";
pub const PROOF: &str = "x-apibond-modu-proof";

fn challenge(channel: [u8; 16]) -> Vec<u8> {
    [b"apibond/modu/v1".as_slice(), &channel].concat()
}

pub fn sign(token: &[u8], channel: [u8; 16]) -> Vec<u8> {
    let key = hmac::Key::new(hmac::HMAC_SHA256, token);
    hmac::sign(&key, &challenge(channel)).as_ref().to_vec()
}

pub fn verify(token: &[u8], channel: [u8; 16], proof: &[u8]) -> bool {
    let key = hmac::Key::new(hmac::HMAC_SHA256, token);
    hmac::verify(&key, &challenge(channel), proof).is_ok()
}

#[test]
fn proof_is_bound_to_token_and_channel() {
    let proof = sign(b"test", [1; 16]);
    assert!(verify(b"test", [1; 16], &proof));
    assert!(!verify(b"test", [2; 16], &proof));
    assert!(!verify(b"other", [1; 16], &proof));
}
