//! Ephemeral Ed25519 SSH certificate & connect access token issuer and verifier.
//!
//! Uses an `aws-lc-rs` Ed25519 host CA keypair to mint short-lived signed access tokens
//! bound to `(org_id, sandbox_id, node_id)` and verify their signature and expiry.

use std::fmt;
use std::sync::Arc;

use aws_lc_rs::signature::{self, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};

use crate::crypto::{MasterKey, format_rfc3339, generate_id, now_unix, random_bytes};

/// Default lifetime (seconds) for an ephemeral SSH/Connect token (5 minutes).
pub const DEFAULT_SSH_TOKEN_TTL_SECS: u64 = 300;
/// Maximum allowed lifetime (seconds) for an ephemeral SSH/Connect token (1 hour).
pub const MAX_SSH_TOKEN_TTL_SECS: u64 = 3_600;
/// Default SSH principal name when omitted from a token request.
pub const DEFAULT_SSH_PRINCIPAL: &str = "root";

const TOKEN_PREFIX: &str = "sbssh_v1";
const SIGNING_DOMAIN: &str = "smortbox-ssh-v1";
const CA_SEED_DOMAIN: &[u8] = b"smortbox-cloud:ssh-ca-ed25519:v1";
const OPENSSH_KEY_TYPE: &[u8] = b"ssh-ed25519";

/// Errors produced by ephemeral SSH token issuance or cryptographic verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SshError {
    /// Host CA key material could not be initialized.
    InvalidKey(String),
    /// Requested TTL was zero or exceeded [`MAX_SSH_TOKEN_TTL_SECS`].
    InvalidTtl(String),
    /// Requested SSH principal contained disallowed characters.
    InvalidPrincipal(String),
    /// Token string did not match `sbssh_v1.<payload>.<signature>`.
    MalformedToken(String),
    /// Ed25519 signature did not verify against the host CA public key.
    InvalidSignature,
    /// Token has expired (`now >= expires_at`).
    Expired { expires_at: i64 },
    /// Underlying OS entropy failure.
    EntropyFailed(String),
}

impl fmt::Display for SshError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidKey(msg) => write!(f, "invalid SSH CA key: {msg}"),
            Self::InvalidTtl(msg) => write!(f, "invalid SSH token TTL: {msg}"),
            Self::InvalidPrincipal(msg) => write!(f, "invalid SSH principal: {msg}"),
            Self::MalformedToken(msg) => write!(f, "malformed SSH token: {msg}"),
            Self::InvalidSignature => f.write_str("SSH token Ed25519 signature verification failed"),
            Self::Expired { expires_at } => {
                write!(f, "SSH token expired at {}", format_rfc3339(*expires_at))
            }
            Self::EntropyFailed(msg) => write!(f, "entropy failure: {msg}"),
        }
    }
}

impl std::error::Error for SshError {}

/// Signed claims embedded inside an ephemeral SSH/Connect access token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshTokenClaims {
    pub jti: String,
    pub org_id: String,
    pub sandbox_id: String,
    pub node_id: String,
    pub node_url: String,
    pub principal: String,
    pub issued_at: i64,
    pub expires_at: i64,
}

/// Parameters for issuing a signed SSH/Connect token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueSshTokenInput<'a> {
    pub org_id: &'a str,
    pub sandbox_id: &'a str,
    pub node_id: &'a str,
    pub node_url: &'a str,
    pub principal: Option<&'a str>,
    pub ttl_seconds: Option<u64>,
}

/// Response payload returned by `POST /v1/sandboxes/{id}/ssh-token`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssuedSshToken {
    pub token: String,
    pub expires_at: String,
    pub ssh_command: String,
    pub connect_url: String,
    pub ca_public_key: String,
    pub signature: String,
    pub org_id: String,
    pub sandbox_id: String,
    pub node_id: String,
    pub principal: String,
}

/// Ed25519 Host Certificate Authority used to sign and verify ephemeral SSH/Connect tokens.
#[derive(Clone)]
pub struct SshCa {
    keypair: Arc<Ed25519KeyPair>,
    public_key_bytes: [u8; 32],
    ca_public_key: String,
}

impl fmt::Debug for SshCa {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SshCa")
            .field("ca_public_key", &self.ca_public_key)
            .finish_non_exhaustive()
    }
}

impl SshCa {
    /// Generates a fresh random Ed25519 host CA keypair from the OS CSPRNG.
    ///
    /// # Errors
    /// Returns [`SshError`] if entropy generation or key construction fails.
    pub fn generate() -> Result<Self, SshError> {
        let seed = random_bytes::<32>().map_err(|err| SshError::EntropyFailed(err.to_string()))?;
        Self::from_seed(seed)
    }

    /// Deterministically derives an Ed25519 host CA keypair from `master_key`.
    ///
    /// # Errors
    /// Returns [`SshError::InvalidKey`] if key construction fails.
    pub fn from_master_key(master_key: &MasterKey) -> Result<Self, SshError> {
        let seed = master_key.derive_subkey(CA_SEED_DOMAIN);
        Self::from_seed(seed)
    }

    /// Constructs an Ed25519 host CA keypair from a raw 32-byte Ed25519 seed.
    ///
    /// # Errors
    /// Returns [`SshError::InvalidKey`] if `aws-lc-rs` rejects the seed or public key length.
    pub fn from_seed(seed: [u8; 32]) -> Result<Self, SshError> {
        let keypair = Ed25519KeyPair::from_seed_unchecked(&seed)
            .map_err(|err| SshError::InvalidKey(err.to_string()))?;
        let public_key_bytes: [u8; 32] = keypair
            .public_key()
            .as_ref()
            .try_into()
            .map_err(|_| SshError::InvalidKey("unexpected Ed25519 public key length".into()))?;
        let ca_public_key = format_openssh_ed25519_public_key(&public_key_bytes);
        Ok(Self {
            keypair: Arc::new(keypair),
            public_key_bytes,
            ca_public_key,
        })
    }

    /// Returns the OpenSSH-formatted CA public key (`ssh-ed25519 <base64> smortbox-cloud-ca`).
    #[must_use]
    pub fn ca_public_key(&self) -> &str {
        &self.ca_public_key
    }

    /// Returns the raw 32-byte Ed25519 public key.
    #[must_use]
    pub const fn public_key_bytes(&self) -> &[u8; 32] {
        &self.public_key_bytes
    }

    /// Issues a short-lived Ed25519-signed SSH/Connect token bound to `(org_id, sandbox_id, node_id)`.
    ///
    /// # Errors
    /// Returns [`SshError`] if `ttl_seconds` or `principal` is invalid or RNG fails.
    pub fn issue_token(&self, input: &IssueSshTokenInput<'_>) -> Result<IssuedSshToken, SshError> {
        self.issue_token_at(input, now_unix())
    }

    /// Deterministic-clock variant of [`SshCa::issue_token`] (useful for testing expiry).
    ///
    /// # Errors
    /// Returns [`SshError`] if `ttl_seconds` or `principal` is invalid or RNG fails.
    pub fn issue_token_at(
        &self,
        input: &IssueSshTokenInput<'_>,
        issued_at: i64,
    ) -> Result<IssuedSshToken, SshError> {
        let ttl_secs = input.ttl_seconds.unwrap_or(DEFAULT_SSH_TOKEN_TTL_SECS);
        if ttl_secs == 0 || ttl_secs > MAX_SSH_TOKEN_TTL_SECS {
            return Err(SshError::InvalidTtl(format!(
                "ttl_seconds must be between 1 and {MAX_SSH_TOKEN_TTL_SECS}"
            )));
        }

        let principal = input
            .principal
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_SSH_PRINCIPAL);
        if principal.len() > 64
            || !principal
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err(SshError::InvalidPrincipal(
                "principal must contain only ASCII letters, digits, underscores, or hyphens".into(),
            ));
        }

        let jti = generate_id("ssh").map_err(|err| SshError::EntropyFailed(err.to_string()))?;
        let ttl_i64 = i64::try_from(ttl_secs).unwrap_or(3_600);
        let expires_at = issued_at.saturating_add(ttl_i64);

        let claims = SshTokenClaims {
            jti,
            org_id: input.org_id.to_owned(),
            sandbox_id: input.sandbox_id.to_owned(),
            node_id: input.node_id.to_owned(),
            node_url: input.node_url.to_owned(),
            principal: principal.to_owned(),
            issued_at,
            expires_at,
        };

        let payload_bytes = serde_json::to_vec(&claims)
            .map_err(|err| SshError::MalformedToken(err.to_string()))?;
        let payload_b64 = URL_SAFE_NO_PAD.encode(payload_bytes);
        let signing_input = format!("{SIGNING_DOMAIN}.{payload_b64}");
        let sig = self.keypair.sign(signing_input.as_bytes());
        let signature = URL_SAFE_NO_PAD.encode(sig.as_ref());
        let token = format!("{TOKEN_PREFIX}.{payload_b64}.{signature}");

        let ssh_host = extract_ssh_host(input.node_url, input.sandbox_id);
        let ssh_command = format!(
            "ssh -o StrictHostKeyChecking=accept-new -o SetEnv=SMORTBOX_SSH_TOKEN={token} {principal}@{ssh_host}"
        );
        let connect_url = build_connect_url(input.node_url, input.sandbox_id, &token);

        Ok(IssuedSshToken {
            token,
            expires_at: format_rfc3339(expires_at),
            ssh_command,
            connect_url,
            ca_public_key: self.ca_public_key.clone(),
            signature,
            org_id: input.org_id.to_owned(),
            sandbox_id: input.sandbox_id.to_owned(),
            node_id: input.node_id.to_owned(),
            principal: principal.to_owned(),
        })
    }

    /// Cryptographically verifies a token's Ed25519 signature and checks expiration against current time.
    ///
    /// # Errors
    /// Returns [`SshError`] if the token is malformed, the signature fails, or the token is expired.
    pub fn verify_token(&self, token: &str) -> Result<SshTokenClaims, SshError> {
        self.verify_token_at(token, now_unix())
    }

    /// Cryptographically verifies a token's Ed25519 signature and expiry against `now`.
    ///
    /// # Errors
    /// Returns [`SshError`] if the token is malformed, the signature fails, or `now >= expires_at`.
    pub fn verify_token_at(&self, token: &str, now: i64) -> Result<SshTokenClaims, SshError> {
        verify_token_with_raw_key(&self.public_key_bytes, token, now)
    }
}

/// Verifies a signed SSH token using an OpenSSH-formatted Ed25519 CA public key string.
///
/// # Errors
/// Returns [`SshError`] if the public key or token is malformed, signature fails, or token expired.
pub fn verify_token_with_ca_public_key(
    ca_public_key: &str,
    token: &str,
    now: i64,
) -> Result<SshTokenClaims, SshError> {
    let raw_key = parse_openssh_ed25519_public_key(ca_public_key)?;
    verify_token_with_raw_key(&raw_key, token, now)
}

fn verify_token_with_raw_key(
    public_key: &[u8; 32],
    token: &str,
    now: i64,
) -> Result<SshTokenClaims, SshError> {
    let trimmed = token.trim();
    let mut parts = trimmed.split('.');
    let prefix = parts
        .next()
        .ok_or_else(|| SshError::MalformedToken("missing token prefix".into()))?;
    let payload_b64 = parts
        .next()
        .ok_or_else(|| SshError::MalformedToken("missing token payload".into()))?;
    let sig_b64 = parts
        .next()
        .ok_or_else(|| SshError::MalformedToken("missing token signature".into()))?;
    if parts.next().is_some() || prefix != TOKEN_PREFIX {
        return Err(SshError::MalformedToken(
            "expected token format 'sbssh_v1.<payload>.<signature>'".into(),
        ));
    }

    let sig_bytes = URL_SAFE_NO_PAD
        .decode(sig_b64)
        .map_err(|_| SshError::MalformedToken("invalid base64url signature".into()))?;
    let signing_input = format!("{SIGNING_DOMAIN}.{payload_b64}");

    let verifier = UnparsedPublicKey::new(&signature::ED25519, public_key);
    verifier
        .verify(signing_input.as_bytes(), &sig_bytes)
        .map_err(|_| SshError::InvalidSignature)?;

    let payload_bytes = URL_SAFE_NO_PAD
        .decode(payload_b64)
        .map_err(|_| SshError::MalformedToken("invalid base64url payload".into()))?;
    let claims: SshTokenClaims = serde_json::from_slice(&payload_bytes)
        .map_err(|err| SshError::MalformedToken(format!("invalid claims JSON: {err}")))?;

    if now >= claims.expires_at {
        return Err(SshError::Expired {
            expires_at: claims.expires_at,
        });
    }

    Ok(claims)
}

fn format_openssh_ed25519_public_key(raw_key: &[u8; 32]) -> String {
    let type_len = u32::try_from(OPENSSH_KEY_TYPE.len()).unwrap_or(11);
    let key_len = u32::try_from(raw_key.len()).unwrap_or(32);
    let mut wire = Vec::with_capacity(4 + OPENSSH_KEY_TYPE.len() + 4 + raw_key.len());
    wire.extend_from_slice(&type_len.to_be_bytes());
    wire.extend_from_slice(OPENSSH_KEY_TYPE);
    wire.extend_from_slice(&key_len.to_be_bytes());
    wire.extend_from_slice(raw_key);
    format!("ssh-ed25519 {} smortbox-cloud-ca", STANDARD.encode(wire))
}

fn parse_openssh_ed25519_public_key(encoded: &str) -> Result<[u8; 32], SshError> {
    let mut fields = encoded.split_whitespace();
    let key_type = fields
        .next()
        .ok_or_else(|| SshError::InvalidKey("empty OpenSSH public key".into()))?;
    if key_type != "ssh-ed25519" {
        return Err(SshError::InvalidKey(format!(
            "unsupported OpenSSH key type '{key_type}'"
        )));
    }
    let blob_b64 = fields
        .next()
        .ok_or_else(|| SshError::InvalidKey("missing OpenSSH public key blob".into()))?;
    let wire = STANDARD
        .decode(blob_b64)
        .map_err(|_| SshError::InvalidKey("invalid base64 in OpenSSH public key".into()))?;

    let expected_header_len = 4 + OPENSSH_KEY_TYPE.len() + 4;
    if wire.len() != expected_header_len + 32 {
        return Err(SshError::InvalidKey(
            "unexpected OpenSSH Ed25519 wire blob length".into(),
        ));
    }
    if &wire[4..4 + OPENSSH_KEY_TYPE.len()] != OPENSSH_KEY_TYPE {
        return Err(SshError::InvalidKey(
            "OpenSSH wire blob type mismatch".into(),
        ));
    }
    let key_slice = &wire[expected_header_len..];
    key_slice
        .try_into()
        .map_err(|_| SshError::InvalidKey("failed to extract 32-byte Ed25519 public key".into()))
}

fn extract_ssh_host(node_url: &str, sandbox_id: &str) -> String {
    let without_scheme = node_url
        .trim()
        .strip_prefix("https://")
        .or_else(|| node_url.trim().strip_prefix("http://"))
        .unwrap_or(node_url.trim());
    let authority = without_scheme.split('/').next().unwrap_or("");
    let host = authority.split(':').next().unwrap_or("");
    if host.is_empty() {
        format!("{sandbox_id}.ssh.smortbox.dev")
    } else {
        format!("{sandbox_id}.{host}")
    }
}

fn build_connect_url(node_url: &str, sandbox_id: &str, token: &str) -> String {
    let base = node_url.trim().trim_end_matches('/');
    let ws_base = if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        format!("wss://{base}")
    };
    format!("{ws_base}/v1/sandboxes/{sandbox_id}/terminal?token={token}")
}
