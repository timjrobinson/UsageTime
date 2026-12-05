//! Sealed uploads: what a client with a token sends instead of plain JSON.
//!
//! A laptop or phone roams, and away from home the configured address may be
//! somebody else's machine. So the token never travels: both sides derive a
//! key from it, the client encrypts what it uploads, and it only counts an
//! upload as delivered when the answer is encrypted with the same key, which
//! only a server that knows the token can produce.
//!
//! ```text
//! key      = HMAC-SHA256(key = token, message = "usagetime sealed ingest v1")
//! request  = nonce (12 random bytes) || AES-256-GCM(key, nonce, aad = "request", JSON)
//! response = nonce (12 random bytes) || AES-256-GCM(key, nonce, aad = "response" || request nonce, JSON)
//! ```
//!
//! The ciphertext ends with the 16 byte tag. The request's nonce in the
//! response's associated data ties an answer to the upload it answers, so a
//! recorded answer cannot be played back for a later one.

use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::hmac;
use ring::rand::{SecureRandom, SystemRandom};

pub const NONCE_LEN: usize = 12;
pub type NonceBytes = [u8; NONCE_LEN];

const KEY_LABEL: &[u8] = b"usagetime sealed ingest v1";
const REQUEST: &[u8] = b"request";
const RESPONSE: &[u8] = b"response";

pub struct Key(LessSafeKey);

impl Key {
    pub fn from_token(token: &str) -> Key {
        let derived = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, token.as_bytes()), KEY_LABEL);
        Key(LessSafeKey::new(UnboundKey::new(&AES_256_GCM, derived.as_ref()).expect("a SHA-256 output is an AES-256 key")))
    }

    /// The body to POST, and its nonce, which the answer must be bound to.
    pub fn seal_request(&self, plain: &[u8]) -> (Vec<u8>, NonceBytes) {
        let nonce = random_nonce();
        (self.seal(nonce, REQUEST, plain), nonce)
    }

    /// `None` when the body was not sealed with this key.
    pub fn open_request(&self, body: &[u8]) -> Option<(Vec<u8>, NonceBytes)> {
        let nonce: NonceBytes = body.get(..NONCE_LEN)?.try_into().ok()?;
        Some((self.open(REQUEST, body)?, nonce))
    }

    pub fn seal_response(&self, request_nonce: &NonceBytes, plain: &[u8]) -> Vec<u8> {
        self.seal(random_nonce(), &response_aad(request_nonce), plain)
    }

    /// `None` when the answer does not come from a holder of this key, or
    /// answers another request.
    pub fn open_response(&self, request_nonce: &NonceBytes, body: &[u8]) -> Option<Vec<u8>> {
        self.open(&response_aad(request_nonce), body)
    }

    fn seal(&self, nonce: NonceBytes, aad: &[u8], plain: &[u8]) -> Vec<u8> {
        let mut text = plain.to_vec();
        self.0
            .seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::from(aad), &mut text)
            .expect("the plaintext is far below the AES-GCM limit");
        let mut body = nonce.to_vec();
        body.append(&mut text);
        body
    }

    fn open(&self, aad: &[u8], body: &[u8]) -> Option<Vec<u8>> {
        let nonce: NonceBytes = body.get(..NONCE_LEN)?.try_into().ok()?;
        let mut text = body[NONCE_LEN..].to_vec();
        let plain = self.0.open_in_place(Nonce::assume_unique_for_key(nonce), Aad::from(aad), &mut text).ok()?.len();
        text.truncate(plain);
        Some(text)
    }
}

fn response_aad(request_nonce: &NonceBytes) -> Vec<u8> {
    [RESPONSE, request_nonce].concat()
}

fn random_nonce() -> NonceBytes {
    let mut nonce = [0; NONCE_LEN];
    SystemRandom::new().fill(&mut nonce).expect("the system has a random source");
    nonce
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn a_request_and_its_answer_open_with_the_same_token() {
        let (client, server) = (Key::from_token("s3cret"), Key::from_token("s3cret"));
        let (body, nonce) = client.seal_request(b"{\"events\":[]}");
        assert!(!body.windows(6).any(|w| w == b"events"));
        let (plain, seen) = server.open_request(&body).unwrap();
        assert_eq!((plain.as_slice(), seen), (&b"{\"events\":[]}"[..], nonce));
        let answer = server.seal_response(&seen, b"{\"stored\":0}");
        assert_eq!(client.open_response(&nonce, &answer).unwrap(), b"{\"stored\":0}");
    }

    #[test]
    fn nothing_opens_with_another_token_or_out_of_place() {
        let (ours, theirs) = (Key::from_token("s3cret"), Key::from_token("guess"));
        let (body, nonce) = ours.seal_request(b"hello");
        assert!(theirs.open_request(&body).is_none());
        assert!(theirs.open_response(&nonce, &theirs.seal_response(&nonce, b"ok")).is_some());
        assert!(ours.open_response(&nonce, &theirs.seal_response(&nonce, b"ok")).is_none());
        // A request sent back is not an answer, and an answer to another request is not one to this.
        assert!(ours.open_response(&nonce, &body).is_none());
        let (_, other) = ours.seal_request(b"later");
        assert!(ours.open_response(&other, &ours.seal_response(&nonce, b"ok")).is_none());
        // Tampering and truncation.
        let mut bent = body.clone();
        *bent.last_mut().unwrap() ^= 1;
        assert!(ours.open_request(&bent).is_none());
        assert!(ours.open_request(&body[..5]).is_none());
        assert!(ours.open_request(&[]).is_none());
    }

    /// The same bytes are checked by the Android app's `SealTest`, so that the
    /// two implementations cannot drift apart.
    #[test]
    fn known_vectors() {
        let key = Key::from_token("correct horse battery staple");
        let nonce: NonceBytes = *b"\x00\x01\x02\x03\x04\x05\x06\x07\x08\x09\x0a\x0b";
        let request = key.seal(nonce, REQUEST, b"{\"device\":{\"id\":\"d\"},\"events\":[]}");
        let response = key.seal(*b"\x10\x11\x12\x13\x14\x15\x16\x17\x18\x19\x1a\x1b", &response_aad(&nonce), b"{\"stored\":0}");
        assert_eq!(hex(&request), "000102030405060708090a0b179503ff39fe5fd77ac551d416984da9615cdd9e7a5d90beec54189a6255b7a728c41c494f6b8d88aa99ca5fa793c9146a");
        assert_eq!(hex(&response), "101112131415161718191a1bc30323dfb844b5662d8208648f20bbbc3fd7d66870fc9424fdf8e641");
    }
}
