//! Server-side Ed25519 `OpenSSH` `SSHSIG` commit signing using `aws-lc-rs`.
//!
//! Private signing keys are generated or loaded exclusively on the runner host
//! and never enter execution sandboxes. Payloads are signed and verified using
//! the standard `OpenSSH` `SSHSIG` v1 format (default namespace `"git"`).

use std::fmt;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use aws_lc_rs::digest;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{self, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use serde::{Deserialize, Serialize};

const SSH_ED25519_KEY_TYPE: &[u8] = b"ssh-ed25519";
const SSHSIG_MAGIC: &[u8] = b"SSHSIG";
const SSHSIG_VERSION: u32 = 1;
const SSHSIG_HASH_ALG: &[u8] = b"sha512";
const SSHSIG_BEGIN: &str = "-----BEGIN SSH SIGNATURE-----";
const SSHSIG_END: &str = "-----END SSH SIGNATURE-----";

/// Errors produced by server-side commit signing and symmetric encryption helpers.
#[derive(Debug)]
pub enum SigningError {
    Io(std::io::Error),
    Crypto(String),
    InvalidSignature(String),
    InvalidPublicKey(String),
}

impl fmt::Display for SigningError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "signing key I/O error: {err}"),
            Self::Crypto(msg) => write!(f, "cryptographic error: {msg}"),
            Self::InvalidSignature(msg) => write!(f, "invalid SSH signature: {msg}"),
            Self::InvalidPublicKey(msg) => write!(f, "invalid SSH public key: {msg}"),
        }
    }
}

impl std::error::Error for SigningError {}

impl From<std::io::Error> for SigningError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

/// Public metadata for the host's Ed25519 signing identity.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PublicKeyInfo {
    pub algorithm: String,
    pub public_key: String,
    pub fingerprint: String,
}

/// Output produced when signing a Git commit payload.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SignedCommitPayload {
    pub signature: String,
    pub raw_signature_base64: String,
    pub public_key: String,
    pub fingerprint: String,
    pub namespace: String,
}

/// Host-side Ed25519 signing authority and key-derivation root for env encryption.
#[derive(Clone)]
pub struct CommitSigner {
    key_pair: Arc<Ed25519KeyPair>,
    pkcs8_secret_hash: [u8; 32],
    comment: String,
}

impl fmt::Debug for CommitSigner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CommitSigner")
            .field("fingerprint", &self.fingerprint())
            .field("comment", &self.comment)
            .finish_non_exhaustive()
    }
}

impl CommitSigner {
    /// Generates a new ephemeral Ed25519 signing key in memory.
    ///
    /// # Errors
    /// Returns [`SigningError::Crypto`] if key generation fails.
    pub fn generate_ephemeral(comment: impl Into<String>) -> Result<Self, SigningError> {
        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng)
            .map_err(|e| SigningError::Crypto(format!("failed to generate Ed25519 key: {e}")))?;
        Self::from_pkcs8_bytes(pkcs8.as_ref(), comment)
    }

    /// Loads an existing PKCS#8 Ed25519 key from `path`, or generates and persists a new one.
    ///
    /// # Errors
    /// Returns [`SigningError`] if reading, generating, or writing the key fails.
    pub fn load_or_generate(
        path: &Path,
        comment: impl Into<String>,
    ) -> Result<Self, SigningError> {
        if path.exists() {
            let bytes = fs::read(path)?;
            return Self::from_pkcs8_bytes(&bytes, comment);
        }

        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }

        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng)
            .map_err(|e| SigningError::Crypto(format!("failed to generate Ed25519 key: {e}")))?;
        fs::write(path, pkcs8.as_ref())?;
        restrict_private_key_permissions(path)?;
        Self::from_pkcs8_bytes(pkcs8.as_ref(), comment)
    }

    fn from_pkcs8_bytes(
        pkcs8_bytes: &[u8],
        comment: impl Into<String>,
    ) -> Result<Self, SigningError> {
        let key_pair = Ed25519KeyPair::from_pkcs8(pkcs8_bytes)
            .map_err(|e| SigningError::Crypto(format!("invalid PKCS#8 Ed25519 key: {e}")))?;
        // Derive a 256-bit host key for encrypting stored environment secrets.
        let mut ctx = digest::Context::new(&digest::SHA256);
        ctx.update(b"smortbox-runner-env-key-v1:");
        ctx.update(pkcs8_bytes);
        let derived = ctx.finish();
        let mut pkcs8_secret_hash = [0u8; 32];
        pkcs8_secret_hash.copy_from_slice(derived.as_ref());

        Ok(Self {
            key_pair: Arc::new(key_pair),
            pkcs8_secret_hash,
            comment: comment.into(),
        })
    }

    /// Returns the raw 32-byte Ed25519 public key bytes.
    #[must_use]
    pub fn raw_public_key(&self) -> &[u8] {
        self.key_pair.public_key().as_ref()
    }

    /// Returns the `OpenSSH` wire-format public key blob.
    #[must_use]
    pub fn openssh_public_key_blob(&self) -> Vec<u8> {
        encode_openssh_ed25519_pubkey(self.raw_public_key())
    }

    /// Formats the public key in `OpenSSH` authorized-key / `allowed_signers` format.
    #[must_use]
    pub fn openssh_public_key(&self) -> String {
        let b64 = STANDARD.encode(self.openssh_public_key_blob());
        if self.comment.is_empty() {
            format!("ssh-ed25519 {b64}")
        } else {
            format!("ssh-ed25519 {b64} {}", self.comment)
        }
    }

    /// Computes the standard `OpenSSH` `SHA256:...` fingerprint of the public key.
    #[must_use]
    pub fn fingerprint(&self) -> String {
        fingerprint_of_wire_blob(&self.openssh_public_key_blob())
    }

    /// Returns structured public key metadata safe to expose over HTTP.
    #[must_use]
    pub fn public_key_info(&self) -> PublicKeyInfo {
        PublicKeyInfo {
            algorithm: "ssh-ed25519".to_owned(),
            public_key: self.openssh_public_key(),
            fingerprint: self.fingerprint(),
        }
    }

    /// Signs a Git commit payload (or arbitrary message) as an armored `OpenSSH` `SSHSIG` v1 block.
    ///
    /// # Errors
    /// Returns [`SigningError::InvalidSignature`] if `namespace` is empty.
    pub fn sign_commit_payload(
        &self,
        payload: &[u8],
        namespace: &str,
    ) -> Result<SignedCommitPayload, SigningError> {
        if namespace.is_empty() {
            return Err(SigningError::InvalidSignature(
                "SSHSIG namespace must not be empty".to_owned(),
            ));
        }

        let signed_data = build_sshsig_signed_data(payload, namespace);
        let sig = self.key_pair.sign(&signed_data);
        let raw_sig = sig.as_ref();

        let pubkey_blob = self.openssh_public_key_blob();
        let mut sig_wire = Vec::with_capacity(4 + SSH_ED25519_KEY_TYPE.len() + 4 + raw_sig.len());
        write_ssh_string(&mut sig_wire, SSH_ED25519_KEY_TYPE);
        write_ssh_string(&mut sig_wire, raw_sig);

        let mut armor_blob = Vec::with_capacity(256);
        armor_blob.extend_from_slice(SSHSIG_MAGIC);
        armor_blob.extend_from_slice(&SSHSIG_VERSION.to_be_bytes());
        write_ssh_string(&mut armor_blob, &pubkey_blob);
        write_ssh_string(&mut armor_blob, namespace.as_bytes());
        write_ssh_string(&mut armor_blob, b"");
        write_ssh_string(&mut armor_blob, SSHSIG_HASH_ALG);
        write_ssh_string(&mut armor_blob, &sig_wire);

        let signature = armor_sshsig(&armor_blob);

        Ok(SignedCommitPayload {
            signature,
            raw_signature_base64: STANDARD.encode(raw_sig),
            public_key: self.openssh_public_key(),
            fingerprint: self.fingerprint(),
            namespace: namespace.to_owned(),
        })
    }

    /// Alias for [`Self::sign_commit_payload`].
    ///
    /// # Errors
    /// Returns [`SigningError::InvalidSignature`] if `namespace` is empty.
    pub fn sign_payload(
        &self,
        payload: &[u8],
        namespace: &str,
    ) -> Result<SignedCommitPayload, SigningError> {
        self.sign_commit_payload(payload, namespace)
    }

    /// Verifies an armored `OpenSSH` `SSHSIG` signature against `payload` and `namespace`.
    ///
    /// If `expected_public_key` is `None`, verification checks against this signer's own public key.
    ///
    /// # Errors
    /// Returns [`SigningError`] if the armored signature or public key format is malformed.
    pub fn verify_commit_payload(
        &self,
        payload: &[u8],
        armored_signature: &str,
        namespace: &str,
        expected_public_key: Option<&str>,
    ) -> Result<bool, SigningError> {
        let expected_blob = match expected_public_key {
            Some(line) => parse_openssh_ed25519_pubkey(line)?,
            None => self.openssh_public_key_blob(),
        };

        verify_sshsig_against_blob(payload, armored_signature, namespace, &expected_blob)
    }

    /// Alias for [`Self::verify_commit_payload`].
    ///
    /// # Errors
    /// Returns [`SigningError`] if the armored signature or public key format is malformed.
    pub fn verify_payload(
        &self,
        payload: &[u8],
        armored_signature: &str,
        namespace: &str,
        expected_public_key: Option<&str>,
    ) -> Result<bool, SigningError> {
        self.verify_commit_payload(payload, armored_signature, namespace, expected_public_key)
    }

    /// Encrypts raw bytes with AES-256-GCM using the host vault key, returning `(ciphertext, nonce)`.
    ///
    /// # Errors
    /// Returns [`SigningError::Crypto`] if randomness or encryption fails.
    pub fn encrypt_vault_bytes(
        &self,
        plaintext: &[u8],
        aad: &[u8],
    ) -> Result<(Vec<u8>, [u8; 12]), SigningError> {
        let mut nonce_bytes = [0u8; 12];
        getrandom::fill(&mut nonce_bytes)
            .map_err(|e| SigningError::Crypto(format!("failed to generate AEAD nonce: {e}")))?;

        let unbound = UnboundKey::new(&AES_256_GCM, &self.pkcs8_secret_hash)
            .map_err(|e| SigningError::Crypto(format!("invalid AES-256-GCM key: {e}")))?;
        let key = LessSafeKey::new(unbound);
        let nonce = Nonce::assume_unique_for_key(nonce_bytes);

        let mut in_out = plaintext.to_vec();
        key.seal_in_place_append_tag(nonce, Aad::from(aad), &mut in_out)
            .map_err(|e| SigningError::Crypto(format!("AEAD seal failed: {e}")))?;

        Ok((in_out, nonce_bytes))
    }

    /// Decrypts raw bytes sealed with [`Self::encrypt_vault_bytes`].
    ///
    /// # Errors
    /// Returns [`SigningError::Crypto`] if the nonce length is invalid or authentication fails.
    pub fn decrypt_vault_bytes(
        &self,
        ciphertext: &[u8],
        nonce_slice: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>, SigningError> {
        let nonce_bytes: [u8; 12] = nonce_slice
            .try_into()
            .map_err(|_| SigningError::Crypto("invalid AES-256-GCM nonce length".to_owned()))?;
        let unbound = UnboundKey::new(&AES_256_GCM, &self.pkcs8_secret_hash)
            .map_err(|e| SigningError::Crypto(format!("invalid AES-256-GCM key: {e}")))?;
        let key = LessSafeKey::new(unbound);
        let nonce = Nonce::assume_unique_for_key(nonce_bytes);

        let mut in_out = ciphertext.to_vec();
        let plaintext = key
            .open_in_place(nonce, Aad::from(aad), &mut in_out)
            .map_err(|e| SigningError::Crypto(format!("AEAD open failed: {e}")))?;
        Ok(plaintext.to_vec())
    }

    /// Encrypts sensitive UTF-8 text (such as environment secrets) with AES-256-GCM at rest.
    ///
    /// # Errors
    /// Returns [`SigningError::Crypto`] if randomness or encryption fails.
    pub fn encrypt_secret_blob(&self, plaintext: &[u8]) -> Result<String, SigningError> {
        let mut nonce_bytes = [0u8; 12];
        getrandom::fill(&mut nonce_bytes)
            .map_err(|e| SigningError::Crypto(format!("failed to generate AEAD nonce: {e}")))?;

        let unbound = UnboundKey::new(&AES_256_GCM, &self.pkcs8_secret_hash)
            .map_err(|e| SigningError::Crypto(format!("invalid AES-256-GCM key: {e}")))?;
        let key = LessSafeKey::new(unbound);
        let nonce = Nonce::assume_unique_for_key(nonce_bytes);

        let mut in_out = plaintext.to_vec();
        key.seal_in_place_append_tag(nonce, Aad::from(b"smortbox-env-v1"), &mut in_out)
            .map_err(|e| SigningError::Crypto(format!("AEAD seal failed: {e}")))?;

        let mut combined = Vec::with_capacity(12 + in_out.len());
        combined.extend_from_slice(&nonce_bytes);
        combined.extend_from_slice(&in_out);
        Ok(format!("enc:v1:{}", STANDARD.encode(combined)))
    }

    /// Decrypts a blob produced by [`Self::encrypt_secret_blob`].
    ///
    /// # Errors
    /// Returns [`SigningError::Crypto`] if decoding or authentication fails.
    pub fn decrypt_secret_blob(&self, encoded: &str) -> Result<Vec<u8>, SigningError> {
        let b64 = encoded
            .strip_prefix("enc:v1:")
            .ok_or_else(|| SigningError::Crypto("unsupported secret blob prefix".to_owned()))?;
        let combined = STANDARD
            .decode(b64)
            .map_err(|e| SigningError::Crypto(format!("invalid base64 secret blob: {e}")))?;
        if combined.len() < 12 + 16 {
            return Err(SigningError::Crypto("truncated secret blob".to_owned()));
        }

        let mut nonce_bytes = [0u8; 12];
        nonce_bytes.copy_from_slice(&combined[..12]);
        let mut ciphertext = combined[12..].to_vec();

        let unbound = UnboundKey::new(&AES_256_GCM, &self.pkcs8_secret_hash)
            .map_err(|e| SigningError::Crypto(format!("invalid AES-256-GCM key: {e}")))?;
        let key = LessSafeKey::new(unbound);
        let nonce = Nonce::assume_unique_for_key(nonce_bytes);

        let plaintext = key
            .open_in_place(nonce, Aad::from(b"smortbox-env-v1"), &mut ciphertext)
            .map_err(|e| SigningError::Crypto(format!("AEAD open failed: {e}")))?;
        Ok(plaintext.to_vec())
    }
}

/// Computes the `OpenSSH` `SHA256:...` fingerprint of a wire-format public key blob.
#[must_use]
pub fn fingerprint_of_wire_blob(wire_blob: &[u8]) -> String {
    let hash = digest::digest(&digest::SHA256, wire_blob);
    format!("SHA256:{}", STANDARD_NO_PAD.encode(hash.as_ref()))
}

/// Encodes a 32-byte raw Ed25519 public key into `OpenSSH` wire format.
fn encode_openssh_ed25519_pubkey(raw_pubkey: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + SSH_ED25519_KEY_TYPE.len() + 4 + raw_pubkey.len());
    write_ssh_string(&mut out, SSH_ED25519_KEY_TYPE);
    write_ssh_string(&mut out, raw_pubkey);
    out
}

/// Parses an `OpenSSH` `ssh-ed25519 <base64> [comment]` public key line into its wire blob.
///
/// # Errors
/// Returns [`SigningError::InvalidPublicKey`] if the key line is malformed or not Ed25519.
pub fn parse_openssh_ed25519_pubkey(line: &str) -> Result<Vec<u8>, SigningError> {
    let mut parts = line.split_whitespace();
    let Some(alg) = parts.next() else {
        return Err(SigningError::InvalidPublicKey(
            "empty public key line".to_owned(),
        ));
    };
    if alg != "ssh-ed25519" {
        return Err(SigningError::InvalidPublicKey(format!(
            "unsupported key algorithm `{alg}`"
        )));
    }
    let Some(b64) = parts.next() else {
        return Err(SigningError::InvalidPublicKey(
            "missing base64 key payload".to_owned(),
        ));
    };
    let wire = STANDARD
        .decode(b64)
        .map_err(|e| SigningError::InvalidPublicKey(format!("invalid base64 public key: {e}")))?;
    // Validate inner wire structure.
    let _ = extract_raw_ed25519_from_wire(&wire)?;
    Ok(wire)
}

fn verify_sshsig_against_blob(
    payload: &[u8],
    armored_signature: &str,
    expected_namespace: &str,
    expected_pubkey_blob: &[u8],
) -> Result<bool, SigningError> {
    let armor_blob = dearmor_sshsig(armored_signature)?;
    let mut cursor = armor_blob.as_slice();

    if cursor.len() < SSHSIG_MAGIC.len() + 4 || &cursor[..SSHSIG_MAGIC.len()] != SSHSIG_MAGIC {
        return Err(SigningError::InvalidSignature(
            "missing SSHSIG magic preamble".to_owned(),
        ));
    }
    cursor = &cursor[SSHSIG_MAGIC.len()..];

    let version = u32::from_be_bytes([cursor[0], cursor[1], cursor[2], cursor[3]]);
    cursor = &cursor[4..];
    if version != SSHSIG_VERSION {
        return Err(SigningError::InvalidSignature(format!(
            "unsupported SSHSIG version {version}"
        )));
    }

    let pubkey_blob = read_ssh_string(&mut cursor)?;
    let namespace_bytes = read_ssh_string(&mut cursor)?;
    let _reserved = read_ssh_string(&mut cursor)?;
    let hash_alg = read_ssh_string(&mut cursor)?;
    let sig_wire = read_ssh_string(&mut cursor)?;

    if !cursor.is_empty() {
        return Err(SigningError::InvalidSignature(
            "unexpected trailing bytes in SSHSIG blob".to_owned(),
        ));
    }

    if pubkey_blob != expected_pubkey_blob {
        return Ok(false);
    }
    if namespace_bytes != expected_namespace.as_bytes() {
        return Ok(false);
    }
    if hash_alg != SSHSIG_HASH_ALG {
        return Err(SigningError::InvalidSignature(
            "unsupported SSHSIG hash algorithm".to_owned(),
        ));
    }

    let raw_pubkey = extract_raw_ed25519_from_wire(pubkey_blob)?;
    let mut sig_cursor = sig_wire;
    let sig_alg = read_ssh_string(&mut sig_cursor)?;
    let raw_sig = read_ssh_string(&mut sig_cursor)?;
    if sig_alg != SSH_ED25519_KEY_TYPE || !sig_cursor.is_empty() {
        return Err(SigningError::InvalidSignature(
            "invalid inner Ed25519 signature blob".to_owned(),
        ));
    }

    let signed_data = build_sshsig_signed_data(payload, expected_namespace);
    let verifier = UnparsedPublicKey::new(&signature::ED25519, raw_pubkey);
    Ok(verifier.verify(&signed_data, raw_sig).is_ok())
}

fn extract_raw_ed25519_from_wire(wire: &[u8]) -> Result<&[u8], SigningError> {
    let mut cursor = wire;
    let key_type = read_ssh_string(&mut cursor)?;
    let raw_key = read_ssh_string(&mut cursor)?;
    if key_type != SSH_ED25519_KEY_TYPE || raw_key.len() != 32 || !cursor.is_empty() {
        return Err(SigningError::InvalidPublicKey(
            "malformed ssh-ed25519 wire blob".to_owned(),
        ));
    }
    Ok(raw_key)
}

fn build_sshsig_signed_data(payload: &[u8], namespace: &str) -> Vec<u8> {
    let digest_val = digest::digest(&digest::SHA512, payload);
    let mut out = Vec::with_capacity(64 + namespace.len() + digest_val.as_ref().len());
    out.extend_from_slice(SSHSIG_MAGIC);
    write_ssh_string(&mut out, namespace.as_bytes());
    write_ssh_string(&mut out, b"");
    write_ssh_string(&mut out, SSHSIG_HASH_ALG);
    write_ssh_string(&mut out, digest_val.as_ref());
    out
}

fn write_ssh_string(buf: &mut Vec<u8>, bytes: &[u8]) {
    let len = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
    buf.extend_from_slice(&len.to_be_bytes());
    buf.extend_from_slice(bytes);
}

fn read_ssh_string<'a>(cursor: &mut &'a [u8]) -> Result<&'a [u8], SigningError> {
    if cursor.len() < 4 {
        return Err(SigningError::InvalidSignature(
            "unexpected EOF reading SSH string length".to_owned(),
        ));
    }
    let len = u32::from_be_bytes([cursor[0], cursor[1], cursor[2], cursor[3]]) as usize;
    *cursor = &cursor[4..];
    if cursor.len() < len {
        return Err(SigningError::InvalidSignature(
            "unexpected EOF reading SSH string payload".to_owned(),
        ));
    }
    let (head, tail) = cursor.split_at(len);
    *cursor = tail;
    Ok(head)
}

fn armor_sshsig(blob: &[u8]) -> String {
    let b64 = STANDARD.encode(blob);
    let mut out = String::with_capacity(SSHSIG_BEGIN.len() + b64.len() + SSHSIG_END.len() + 16);
    out.push_str(SSHSIG_BEGIN);
    out.push('\n');
    for chunk in b64.as_bytes().chunks(70) {
        if let Ok(line) = std::str::from_utf8(chunk) {
            out.push_str(line);
            out.push('\n');
        }
    }
    out.push_str(SSHSIG_END);
    out.push('\n');
    out
}

fn dearmor_sshsig(armored: &str) -> Result<Vec<u8>, SigningError> {
    let mut collecting = false;
    let mut saw_end = false;
    let mut b64 = String::new();

    for line in armored.lines().map(str::trim) {
        if line == SSHSIG_BEGIN {
            collecting = true;
            continue;
        }
        if line == SSHSIG_END {
            saw_end = true;
            break;
        }
        if collecting && !line.is_empty() {
            b64.push_str(line);
        }
    }

    if !collecting || !saw_end {
        return Err(SigningError::InvalidSignature(
            "missing SSH SIGNATURE armor boundaries".to_owned(),
        ));
    }

    STANDARD
        .decode(&b64)
        .map_err(|e| SigningError::InvalidSignature(format!("invalid base64 in SSHSIG: {e}")))
}

#[cfg(unix)]
fn restrict_private_key_permissions(path: &Path) -> Result<(), std::io::Error> {
    use std::os::unix::fs::PermissionsExt as _;
    let perms = fs::Permissions::from_mode(0o600);
    fs::set_permissions(path, perms)
}

#[cfg(not(unix))]
fn restrict_private_key_permissions(_path: &Path) -> Result<(), std::io::Error> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_and_verifies_git_commit_payload() -> Result<(), SigningError> {
        let signer = CommitSigner::generate_ephemeral("test@smortbox")?;
        let payload = b"tree 4b825dc642cb6eb9a060e54bf8d69288fbee4904\n\ninitial commit\n";
        let result = signer.sign_commit_payload(payload, "git")?;

        assert!(result.public_key.starts_with("ssh-ed25519 "));
        assert!(result.fingerprint.starts_with("SHA256:"));
        assert!(result.signature.contains(SSHSIG_BEGIN));
        assert!(result.signature.contains(SSHSIG_END));

        assert!(signer.verify_commit_payload(payload, &result.signature, "git", None)?);
        assert!(!signer.verify_commit_payload(
            b"tampered payload",
            &result.signature,
            "git",
            None
        )?);
        assert!(!signer.verify_commit_payload(payload, &result.signature, "other-ns", None)?);
        Ok(())
    }

    #[test]
    fn encrypts_and_decrypts_environment_secrets() -> Result<(), SigningError> {
        let signer = CommitSigner::generate_ephemeral("test@smortbox")?;
        let secret = br#"{"OPENAI_API_KEY":"sk-test-123"}"#;
        let encrypted = signer.encrypt_secret_blob(secret)?;
        assert!(encrypted.starts_with("enc:v1:"));
        assert!(!encrypted.contains("sk-test-123"));
        let decrypted = signer.decrypt_secret_blob(&encrypted)?;
        assert_eq!(decrypted, secret);
        Ok(())
    }

    #[test]
    fn encrypts_and_decrypts_vault_bytes_with_aad_binding() -> Result<(), SigningError> {
        let signer = CommitSigner::generate_ephemeral("test@smortbox")?;
        let secret = br#"{"accessToken":"byos-secret-token"}"#;
        let (ciphertext, nonce) = signer.encrypt_vault_bytes(secret, b"smortbox-byos-v1:claude_code")?;
        assert!(!ciphertext.windows(b"byos-secret-token".len()).any(|w| w == b"byos-secret-token"));
        let plaintext = signer.decrypt_vault_bytes(&ciphertext, &nonce, b"smortbox-byos-v1:claude_code")?;
        assert_eq!(plaintext, secret);
        assert!(
            signer
                .decrypt_vault_bytes(&ciphertext, &nonce, b"smortbox-byos-v1:codex")
                .is_err()
        );
        Ok(())
    }
}
