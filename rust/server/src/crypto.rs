//! Encryption at rest (AES-256-GCM), HMAC-SHA256 webhook signing, and opaque token generation.

use std::fmt::Write as _;
use std::sync::Arc;

use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use aws_lc_rs::digest::{SHA256, digest};
use aws_lc_rs::hmac;

const ENVELOPE_PREFIX: &str = "enc:v1:";

/// Holds the 256-bit key used to encrypt secrets and webhook signing secrets at rest in SQLite.
#[derive(Clone)]
pub struct VaultKey(Arc<[u8; 32]>);

impl VaultKey {
    /// Derives a 256-bit AES key from arbitrary key material (e.g. `SMORTBOX_SECRET_KEY` or `SMORTBOX_API_KEY`).
    #[must_use]
    pub fn from_passphrase(passphrase: &str) -> Self {
        let mut input = Vec::with_capacity(passphrase.len() + 24);
        input.extend_from_slice(b"smortbox:vault:v1:");
        input.extend_from_slice(passphrase.as_bytes());
        let hash = digest(&SHA256, &input);
        let mut key = [0u8; 32];
        key.copy_from_slice(hash.as_ref());
        Self(Arc::new(key))
    }

    /// Encrypts plaintext into an `"enc:v1:<24-hex-nonce>:<hex-ciphertext>"` string.
    ///
    /// # Errors
    /// Fails if OS randomness or AEAD sealing fails.
    pub fn encrypt(&self, plaintext: &str) -> Result<String, String> {
        let mut nonce_bytes = [0u8; 12];
        getrandom::fill(&mut nonce_bytes).map_err(|e| format!("randomness failed: {e}"))?;
        let unbound =
            UnboundKey::new(&AES_256_GCM, self.0.as_ref()).map_err(|_| "invalid vault key")?;
        let key = LessSafeKey::new(unbound);
        let mut in_out = plaintext.as_bytes().to_vec();
        key.seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce_bytes),
            Aad::empty(),
            &mut in_out,
        )
        .map_err(|_| "encryption failed".to_owned())?;
        Ok(format!(
            "{ENVELOPE_PREFIX}{}:{}",
            hex_encode(&nonce_bytes),
            hex_encode(&in_out)
        ))
    }

    /// Decrypts an `"enc:v1:..."` envelope, or returns legacy plaintext unchanged for backward DB compatibility.
    ///
    /// # Errors
    /// Fails if an encrypted envelope is malformed or fails authentication.
    pub fn decrypt(&self, stored: &str) -> Result<String, String> {
        let Some(rest) = stored.strip_prefix(ENVELOPE_PREFIX) else {
            return Ok(stored.to_owned());
        };
        let Some((nonce_hex, cipher_hex)) = rest.split_once(':') else {
            return Err("malformed encrypted secret".into());
        };
        let nonce_vec = hex_decode(nonce_hex)?;
        let nonce_arr: [u8; 12] = nonce_vec
            .try_into()
            .map_err(|_| "invalid nonce length".to_owned())?;
        let mut cipher = hex_decode(cipher_hex)?;
        let unbound =
            UnboundKey::new(&AES_256_GCM, self.0.as_ref()).map_err(|_| "invalid vault key")?;
        let key = LessSafeKey::new(unbound);
        let plain = key
            .open_in_place(
                Nonce::assume_unique_for_key(nonce_arr),
                Aad::empty(),
                &mut cipher,
            )
            .map_err(|_| "secret decryption failed (wrong key or tampered data)".to_owned())?;
        String::from_utf8(plain.to_vec()).map_err(|_| "decrypted secret is not UTF-8".to_owned())
    }
}

/// Computes lowercase hex HMAC-SHA256 for webhook request signing.
#[must_use]
pub fn hmac_sha256_hex(secret: &str, payload: &[u8]) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let tag = hmac::sign(&key, payload);
    hex_encode(tag.as_ref())
}

/// Generates an opaque proxy placeholder token (`sbsec_<32 hex chars>`).
///
/// # Errors
/// Fails if OS randomness fails.
pub fn secret_placeholder() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| format!("randomness failed: {e}"))?;
    Ok(format!("sbsec_{}", hex_encode(&bytes)))
}

#[must_use]
pub fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn hex_decode(hex: &str) -> Result<Vec<u8>, String> {
    if !hex.len().is_multiple_of(2) {
        return Err("odd hex length".into());
    }
    let mut out = Vec::with_capacity(hex.len() / 2);
    let bytes = hex.as_bytes();
    for pair in bytes.as_chunks::<2>().0 {
        let hi = from_hex_digit(pair[0])?;
        let lo = from_hex_digit(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn from_hex_digit(b: u8) -> Result<u8, String> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err("invalid hex digit".into()),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn aes_gcm_roundtrip_and_legacy_fallback() {
        let key = VaultKey::from_passphrase("super-secret-smortbox-master-key-1234");
        let enc = key.encrypt("Bearer sk-live-999").unwrap();
        assert!(enc.starts_with(ENVELOPE_PREFIX));
        assert!(!enc.contains("sk-live-999"));
        assert_eq!(key.decrypt(&enc).unwrap(), "Bearer sk-live-999");

        // Legacy plaintext passes through cleanly.
        assert_eq!(key.decrypt("[]").unwrap(), "[]");

        // Wrong key fails authentication.
        let other = VaultKey::from_passphrase("different-key-0000000000000000000000");
        assert!(other.decrypt(&enc).is_err());
    }

    #[test]
    fn hmac_and_placeholder_format() {
        let sig = hmac_sha256_hex("whsec_test", b"{\"event\":\"sandbox.started\"}");
        assert_eq!(sig.len(), 64);
        assert_eq!(
            sig,
            hmac_sha256_hex("whsec_test", b"{\"event\":\"sandbox.started\"}")
        );
        let ph = secret_placeholder().unwrap();
        assert!(ph.starts_with("sbsec_"));
        assert_eq!(ph.len(), 38);
    }
}
