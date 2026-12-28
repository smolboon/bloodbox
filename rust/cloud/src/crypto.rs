//! Cryptographic primitives for `smortbox-cloud`.
//!
//! Uses `aws-lc-rs` for `SHA-256` hashing, `HMAC-SHA256` webhook signing, and
//! `AES-256-GCM` authenticated envelope encryption, plus `getrandom` for CSPRNG
//! token generation and `subtle` for constant-time comparisons.

use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use aws_lc_rs::{digest, hmac};
use subtle::ConstantTimeEq;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

/// Length in bytes of an `AES-256-GCM` key.
pub const MASTER_KEY_LEN: usize = 32;
/// Length in bytes of an `AES-256-GCM` nonce (96 bits).
pub const NONCE_LEN: usize = 12;

/// Unambiguous 32-character alphabet for human-typeable claim codes (no `0/O/1/I`).
const CLAIM_ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// Errors produced by cryptographic operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CryptoError {
    /// OS entropy source failed.
    EntropyFailed(String),
    /// Provided key material had an invalid length or encoding.
    InvalidKey(String),
    /// Provided hex string was malformed.
    InvalidHex(String),
    /// Nonce length was invalid for `AES-256-GCM`.
    InvalidNonceLength(usize),
    /// Authenticated encryption failed.
    EncryptFailed,
    /// Authenticated decryption or tag verification failed.
    DecryptFailed,
}

impl fmt::Display for CryptoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EntropyFailed(msg) => write!(f, "entropy failure: {msg}"),
            Self::InvalidKey(msg) => write!(f, "invalid key: {msg}"),
            Self::InvalidHex(msg) => write!(f, "invalid hex: {msg}"),
            Self::InvalidNonceLength(len) => {
                write!(f, "invalid nonce length {len}, expected {NONCE_LEN}")
            }
            Self::EncryptFailed => f.write_str("AES-256-GCM encryption failed"),
            Self::DecryptFailed => f.write_str("AES-256-GCM decryption failed"),
        }
    }
}

impl std::error::Error for CryptoError {}

/// A 256-bit master key for envelope encryption of secrets, webhook keys, and claim tokens.
///
/// Intentionally omits raw bytes from [`fmt::Debug`] to prevent accidental log leakage.
#[derive(Clone)]
pub struct MasterKey {
    bytes: [u8; MASTER_KEY_LEN],
}

impl fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MasterKey([REDACTED])")
    }
}

impl MasterKey {
    /// Constructs a master key from raw 32-byte key material.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; MASTER_KEY_LEN]) -> Self {
        Self { bytes }
    }

    /// Generates a fresh random 256-bit master key from the OS CSPRNG.
    ///
    /// # Errors
    /// Returns [`CryptoError::EntropyFailed`] if `getrandom` fails.
    pub fn generate() -> Result<Self, CryptoError> {
        Ok(Self {
            bytes: random_bytes::<MASTER_KEY_LEN>()?,
        })
    }

    /// Parses a 64-character hex string into a 256-bit master key.
    ///
    /// # Errors
    /// Returns [`CryptoError::InvalidHex`] or [`CryptoError::InvalidKey`] if the input
    /// is not valid 32-byte hex.
    pub fn from_hex(hex: &str) -> Result<Self, CryptoError> {
        let decoded = hex_decode(hex.trim())?;
        let bytes: [u8; MASTER_KEY_LEN] = decoded.try_into().map_err(|vec: Vec<u8>| {
            CryptoError::InvalidKey(format!(
                "expected {MASTER_KEY_LEN} bytes (64 hex chars), got {} bytes",
                vec.len()
            ))
        })?;
        Ok(Self { bytes })
    }

    /// Derives a 256-bit key deterministically from an arbitrary passphrase via `SHA-256`.
    #[must_use]
    pub fn from_passphrase(passphrase: &str) -> Self {
        Self {
            bytes: sha256_bytes(passphrase.as_bytes()),
        }
    }

    /// Derives a domain-separated 32-byte subkey seed from this master key via `SHA-256`.
    #[must_use]
    pub fn derive_subkey(&self, domain: &[u8]) -> [u8; MASTER_KEY_LEN] {
        let mut material = Vec::with_capacity(domain.len() + 1 + MASTER_KEY_LEN);
        material.extend_from_slice(domain);
        material.push(0x00);
        material.extend_from_slice(&self.bytes);
        sha256_bytes(&material)
    }

    fn less_safe_key(&self) -> Result<LessSafeKey, CryptoError> {
        let unbound = UnboundKey::new(&AES_256_GCM, &self.bytes)
            .map_err(|_| CryptoError::InvalidKey("AES-256-GCM key rejected".into()))?;
        Ok(LessSafeKey::new(unbound))
    }
}

/// Ciphertext paired with its 96-bit `AES-256-GCM` nonce.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncryptedBlob {
    /// Ciphertext with appended 16-byte GCM authentication tag.
    pub ciphertext: Vec<u8>,
    /// Random 12-byte nonce unique to this encryption operation.
    pub nonce: Vec<u8>,
}

/// Encrypts `plaintext` using `AES-256-GCM` with associated authenticated data `aad`.
///
/// # Errors
/// Returns [`CryptoError`] if nonce generation or encryption fails.
pub fn encrypt_with_aad(
    key: &MasterKey,
    plaintext: &[u8],
    aad: &[u8],
) -> Result<EncryptedBlob, CryptoError> {
    let nonce_bytes = random_bytes::<NONCE_LEN>()?;
    let nonce = Nonce::assume_unique_for_key(nonce_bytes);
    let sealing_key = key.less_safe_key()?;

    let mut buffer = plaintext.to_vec();
    sealing_key
        .seal_in_place_append_tag(nonce, Aad::from(aad), &mut buffer)
        .map_err(|_| CryptoError::EncryptFailed)?;

    Ok(EncryptedBlob {
        ciphertext: buffer,
        nonce: nonce_bytes.to_vec(),
    })
}

/// Decrypts `blob` using `AES-256-GCM` and verifies `aad` and the authentication tag.
///
/// # Errors
/// Returns [`CryptoError`] if the nonce length is wrong or tag verification fails.
pub fn decrypt_with_aad(
    key: &MasterKey,
    blob: &EncryptedBlob,
    aad: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    let nonce_array: [u8; NONCE_LEN] = blob
        .nonce
        .as_slice()
        .try_into()
        .map_err(|_| CryptoError::InvalidNonceLength(blob.nonce.len()))?;
    let nonce = Nonce::assume_unique_for_key(nonce_array);
    let opening_key = key.less_safe_key()?;

    let mut buffer = blob.ciphertext.clone();
    let plaintext = opening_key
        .open_in_place(nonce, Aad::from(aad), &mut buffer)
        .map_err(|_| CryptoError::DecryptFailed)?;
    Ok(plaintext.to_vec())
}

/// Computes raw 32-byte `SHA-256` digest of `data`.
#[must_use]
pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let d = digest::digest(&digest::SHA256, data);
    let mut out = [0u8; 32];
    out.copy_from_slice(d.as_ref());
    out
}

/// Computes lowercase hex-encoded `SHA-256` digest of `data`.
#[must_use]
pub fn sha256_hex(data: &[u8]) -> String {
    hex_encode(&sha256_bytes(data))
}

/// Constant-time byte-slice comparison via `subtle`.
#[must_use]
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.ct_eq(b).into()
}

/// Computes lowercase hex `HMAC-SHA256(secret, payload)`.
#[must_use]
pub fn hmac_sha256_hex(secret: &[u8], payload: &[u8]) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret);
    let tag = hmac::sign(&key, payload);
    hex_encode(tag.as_ref())
}

/// Signs a webhook payload with `HMAC-SHA256` over `"{timestamp}.{body}"`.
///
/// Returns the formatted `X-Smortbox-Signature` header value: `t={timestamp},v1={hex}`.
#[must_use]
pub fn sign_webhook_payload(secret: &str, timestamp: i64, body: &[u8]) -> String {
    let sig_hex = webhook_signature_hex(secret, timestamp, body);
    format!("t={timestamp},v1={sig_hex}")
}

/// Computes the raw lowercase hex signature for `"{timestamp}.{body}"`.
#[must_use]
pub fn webhook_signature_hex(secret: &str, timestamp: i64, body: &[u8]) -> String {
    let mut signed = format!("{timestamp}.").into_bytes();
    signed.extend_from_slice(body);
    hmac_sha256_hex(secret.as_bytes(), &signed)
}

/// Default Stripe webhook timestamp replay tolerance (5 minutes).
pub const STRIPE_SIGNATURE_TOLERANCE_SECS: u64 = 300;

/// Verifies a `X-Smortbox-Signature` header (`t={timestamp},v1={hex}`) in constant time.
#[must_use]
pub fn verify_webhook_signature(secret: &str, body: &[u8], header: &str) -> bool {
    let mut timestamp: Option<i64> = None;
    let mut sig_v1: Option<&str> = None;
    for part in header.split(',') {
        let part = part.trim();
        if let Some(ts) = part.strip_prefix("t=") {
            timestamp = ts.parse::<i64>().ok();
        } else if let Some(v1) = part.strip_prefix("v1=") {
            sig_v1 = Some(v1);
        }
    }
    let (Some(ts), Some(given)) = (timestamp, sig_v1) else {
        return false;
    };
    let expected = webhook_signature_hex(secret, ts, body);
    constant_time_eq(expected.as_bytes(), given.as_bytes())
}

/// Verifies a `Stripe-Signature` header (`t={timestamp},v1={hex}[,v1={hex}...]`) in constant time
/// over `"{t}.{raw_body}"`, enforcing `|now - t| <= tolerance_secs`.
#[must_use]
pub fn verify_stripe_signature(
    secret: &str,
    body: &[u8],
    header: &str,
    now: i64,
    tolerance_secs: u64,
) -> bool {
    let mut timestamp: Option<i64> = None;
    let mut signatures: Vec<&str> = Vec::new();
    for part in header.split(',') {
        let part = part.trim();
        if let Some(ts) = part.strip_prefix("t=") {
            timestamp = ts.parse::<i64>().ok();
        } else if let Some(v1) = part.strip_prefix("v1=")
            && !v1.is_empty()
        {
            signatures.push(v1);
        }
    }
    let Some(ts) = timestamp else {
        return false;
    };
    if signatures.is_empty() || now.abs_diff(ts) > tolerance_secs {
        return false;
    }
    let expected = webhook_signature_hex(secret, ts, body);
    let mut matched = false;
    for candidate in signatures {
        if constant_time_eq(expected.as_bytes(), candidate.as_bytes()) {
            matched = true;
        }
    }
    matched
}

/// Fills a fixed-size array with cryptographically secure random bytes.
///
/// # Errors
/// Returns [`CryptoError::EntropyFailed`] if the OS RNG fails.
pub fn random_bytes<const N: usize>() -> Result<[u8; N], CryptoError> {
    let mut buf = [0u8; N];
    getrandom::fill(&mut buf).map_err(|err| CryptoError::EntropyFailed(err.to_string()))?;
    Ok(buf)
}

/// Generates a random prefixed resource ID such as `org_a1b2c3d4e5f60718`.
///
/// # Errors
/// Returns [`CryptoError::EntropyFailed`] if the OS RNG fails.
pub fn generate_id(prefix: &str) -> Result<String, CryptoError> {
    let bytes = random_bytes::<10>()?;
    Ok(format!("{prefix}_{}", hex_encode(&bytes)))
}

/// Generates a scoped API key (`sbk_` + 48 hex chars = 192 bits of entropy).
///
/// # Errors
/// Returns [`CryptoError::EntropyFailed`] if the OS RNG fails.
pub fn generate_api_key() -> Result<String, CryptoError> {
    let bytes = random_bytes::<24>()?;
    Ok(format!("sbk_{}", hex_encode(&bytes)))
}

/// Extracts the non-secret display prefix of an API key (up to 12 ASCII chars, e.g. `sbk_a1b2c3d4`).
#[must_use]
pub fn api_key_prefix(key: &str) -> String {
    key.chars().take(12).collect()
}

/// Generates a zero-secret outbound proxy placeholder (`sbsec_` + 32 hex chars).
///
/// # Errors
/// Returns [`CryptoError::EntropyFailed`] if the OS RNG fails.
pub fn generate_secret_placeholder() -> Result<String, CryptoError> {
    let bytes = random_bytes::<16>()?;
    Ok(format!("sbsec_{}", hex_encode(&bytes)))
}

/// Generates a secret polling token for the agent self-signup claim flow (`sbpt_` + 48 hex chars).
///
/// # Errors
/// Returns [`CryptoError::EntropyFailed`] if the OS RNG fails.
pub fn generate_poll_token() -> Result<String, CryptoError> {
    let bytes = random_bytes::<24>()?;
    Ok(format!("sbpt_{}", hex_encode(&bytes)))
}

/// Generates a webhook signing secret (`whsec_` + 48 hex chars).
///
/// # Errors
/// Returns [`CryptoError::EntropyFailed`] if the OS RNG fails.
pub fn generate_webhook_secret() -> Result<String, CryptoError> {
    let bytes = random_bytes::<24>()?;
    Ok(format!("whsec_{}", hex_encode(&bytes)))
}

/// Generates a human-typeable claim code formatted as `XXXX-YYYY` (40 bits of entropy).
///
/// # Errors
/// Returns [`CryptoError::EntropyFailed`] if the OS RNG fails.
pub fn generate_claim_code() -> Result<String, CryptoError> {
    let bytes = random_bytes::<8>()?;
    let mut out = String::with_capacity(9);
    for (idx, byte) in bytes.iter().enumerate() {
        if idx == 4 {
            out.push('-');
        }
        let ch = CLAIM_ALPHABET[usize::from(byte & 0x1F)];
        out.push(char::from(ch));
    }
    Ok(out)
}

/// Encodes `bytes` as lowercase hexadecimal.
#[must_use]
pub fn hex_encode(bytes: &[u8]) -> String {
    const LUT: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(char::from(LUT[usize::from(byte >> 4)]));
        out.push(char::from(LUT[usize::from(byte & 0x0F)]));
    }
    out
}

/// Decodes a hexadecimal string into raw bytes.
///
/// # Errors
/// Returns [`CryptoError::InvalidHex`] if the string has odd length or non-hex digits.
pub fn hex_decode(input: &str) -> Result<Vec<u8>, CryptoError> {
    let raw = input.as_bytes();
    if !raw.len().is_multiple_of(2) {
        return Err(CryptoError::InvalidHex("odd hex string length".into()));
    }
    let mut out = Vec::with_capacity(raw.len() / 2);
    let (pairs, _) = raw.as_chunks::<2>();
    for pair in pairs {
        let hi = decode_nibble(pair[0])?;
        let lo = decode_nibble(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn decode_nibble(byte: u8) -> Result<u8, CryptoError> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        other => Err(CryptoError::InvalidHex(format!(
            "unexpected byte 0x{other:02x}"
        ))),
    }
}

/// Returns the current Unix timestamp in seconds.
#[must_use]
pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Formats a Unix timestamp (seconds) as an RFC 3339 UTC timestamp string.
#[must_use]
pub fn format_rfc3339(unix_secs: i64) -> String {
    OffsetDateTime::from_unix_timestamp(unix_secs)
        .ok()
        .and_then(|dt| dt.format(&Rfc3339).ok())
        .unwrap_or_else(|| "1970-01-01T00:00:00Z".into())
}
