//! PKCE primitives and the base64url encoding the Platform authorization uses.
//!
//! Port of the `node:crypto` half of `packages/account/deepseek-account/src/index.ts`
//! (`randomBytes(32).toString('base64url')`, `createHash('sha256')`, `timingSafeEqual`).
//! The oracle ships no device-code flow: the browser page receives the S256
//! challenge and returns the code to the loopback `/oauth/callback` route.

use sha2::{Digest as _, Sha256};

/// Bytes of entropy behind the code verifier and the `state` value.
pub const SECRET_BYTES: usize = 32;

/// Buffer length of the RFC 7636 verifier (`32` random bytes, base64url).
pub const VERIFIER_LENGTH: usize = 43;

/// The RFC 4648 §5 alphabet, without padding.
const BASE64URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Encode bytes as unpadded base64url.
#[must_use]
pub fn base64url_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let first = usize::from(chunk[0]);
        let second = chunk.get(1).copied().map(usize::from);
        let third = chunk.get(2).copied().map(usize::from);
        out.push(char::from(BASE64URL[first >> 2]));
        out.push(char::from(
            BASE64URL[((first & 0b11) << 4) | second.map_or(0, |value| value >> 4)],
        ));
        if let Some(second) = second {
            out.push(char::from(
                BASE64URL[((second & 0b1111) << 2) | third.map_or(0, |value| value >> 6)],
            ));
        }
        if let Some(third) = third {
            out.push(char::from(BASE64URL[third & 0b11_1111]));
        }
    }
    out
}

/// `base64url(sha256(verifier))`, the S256 code challenge (RFC 7636 §4.2).
#[must_use]
pub fn code_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    base64url_encode(digest.as_slice())
}

/// Compare two strings without leaking where they differ.
#[must_use]
pub fn constant_time_eq(left: &str, right: &str) -> bool {
    let left = left.as_bytes();
    let right = right.as_bytes();
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0_u8;
    for (a, b) in left.iter().zip(right) {
        difference |= a ^ b;
    }
    difference == 0
}

/// Random bytes from the operating system's CSPRNG.
fn random_bytes<const N: usize>() -> [u8; N] {
    let mut out = [0_u8; N];
    let mut filled = 0;
    while filled < N {
        // A v4 UUID carries 16 CSPRNG bytes; the version and variant bits it
        // spends are not part of the payload the caller sees.
        let uuid = *uuid::Uuid::new_v4().as_bytes();
        let take = (N - filled).min(uuid.len());
        out[filled..filled + take].copy_from_slice(&uuid[..take]);
        filled += take;
    }
    out
}

/// One attempt's PKCE secret, its `state` value, and the S256 challenge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pkce {
    /// The code verifier kept until the exchange (and the cancellation).
    pub verifier: String,
    /// The CSRF/fixation guard returned unchanged by the browser callback.
    pub state: String,
    /// `base64url(sha256(verifier))`, sent with the initialization.
    pub challenge: String,
}

impl Pkce {
    /// Mint one attempt's secrets from the CSPRNG.
    #[must_use]
    pub fn generate() -> Self {
        Self::from_entropy(
            &random_bytes::<SECRET_BYTES>(),
            &random_bytes::<SECRET_BYTES>(),
        )
    }

    /// Mint one attempt's secrets from explicit entropy, for a deterministic test.
    #[must_use]
    pub fn from_entropy(verifier_entropy: &[u8], state_entropy: &[u8]) -> Self {
        let verifier = base64url_encode(verifier_entropy);
        Self {
            state: base64url_encode(state_entropy),
            challenge: code_challenge(&verifier),
            verifier,
        }
    }
}

/// A fresh random value of `N` CSPRNG bytes, base64url encoded (the HTML nonce).
#[must_use]
pub fn random_token<const N: usize>() -> String {
    base64url_encode(&random_bytes::<N>())
}
