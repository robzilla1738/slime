//! Privacy-preserving recording capture, type-driven stand-ins, `Secret<T>` enforcement,
//! multi-encoding planted-value leak scanning, `SLMENC01` ChaCha20-Poly1305 encryption,
//! TTL retention/purge, and hash-chained access audit logging (`W06`).

use std::fmt;

pub mod classify;
pub mod crypto;
pub mod envelope;
pub mod scrub;

pub use classify::{
    is_secret_type_name, FieldPrivacy, MirStructPrivacy, PrivateShape, SecretHandling,
    StandInGenerator, TypePrivacySchema,
};
pub use crypto::{
    aead_open, aead_seal, base64_decode, base64_encode, base64url_decode, base64url_encode,
    chacha20_xor, ct_eq, hkdf_sha256, hmac_sha256, poly1305_tag, zeroize_bytes, NonceGen,
    RecordingKey,
};
pub use envelope::{
    open_envelope, open_envelope_with_keyring, peek_envelope_header, purge_expired_dir,
    seal_envelope, AccessAuditLog, AuditAction, AuditEntry, EnvelopeHeader, PurgeReport,
    RecordingKind, TtlPolicy, ENVELOPE_MAGIC, ENVELOPE_VERSION, MAX_AAD_BYTES, MAX_ENVELOPE_BYTES,
};
pub use scrub::{
    apply_privacy_to_json, assert_no_leaks, capture_crash_snapshot, capture_request_archive,
    capture_slimerun, capture_tape, sanitize_log_line, scan_bytes_for_leaks, scan_crash_snapshot,
    scan_log, scan_request_archive, scan_slimerun, scan_tape, CaptureReport, LeakEncoding,
    LeakFinding, PlantedValue,
};

/// Typed errors returned by privacy classification, capture, encryption, retention, and audit APIs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrivacyError {
    /// Attempted to record a `Secret<T>` field or value from a module containing erased secrets.
    SecretRejected { context: String },
    /// Requested cryptographic operation could not obtain entropy or key material.
    RngUnavailable(String),
    /// Nonce generator reached `u64::MAX` and refused to wrap.
    NonceExhausted,
    /// HKDF output exceeded RFC 5869 `255 * 32` byte limit.
    InvalidLength(String),
    /// Envelope magic, version, flags, lengths, or framing failed strict validation.
    InvalidEnvelope(String),
    /// Caller supplied a key whose `key_id` does not match the envelope header.
    BadKey { expected: String, actual: String },
    /// Envelope exceeded its retention TTL (`now_ms >= expires_at_ms`).
    Expired { expires_at_ms: u64, now_ms: u64 },
    /// Poly1305 authentication tag failed (ciphertext, nonce, AAD, or header tampered).
    Tampered,
    /// Open or seal request omitted a required non-empty actor/purpose/recording_id identity.
    MissingAuditIdentity(&'static str),
    /// Access audit log chain was tampered with, truncated, reordered, or malformed.
    AuditIntegrity(String),
    /// Underlying codec error while decoding/re-encoding a recording container.
    Codec(String),
    /// I/O error while persisting audit logs or wiping/purging expired recordings.
    Io(String),
}

impl fmt::Display for PrivacyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SecretRejected { context } => {
                write!(f, "secret value rejected from recording: {context}")
            }
            Self::RngUnavailable(msg) => write!(f, "cryptographic RNG unavailable: {msg}"),
            Self::NonceExhausted => f.write_str("AEAD nonce generator exhausted"),
            Self::InvalidLength(msg) => write!(f, "invalid privacy buffer length: {msg}"),
            Self::InvalidEnvelope(msg) => write!(f, "invalid SLMENC01 envelope: {msg}"),
            Self::BadKey { expected, actual } => {
                write!(f, "envelope key mismatch: expected {expected}, got {actual}")
            }
            Self::Expired {
                expires_at_ms,
                now_ms,
            } => write!(
                f,
                "recording expired at {expires_at_ms} ms (current time {now_ms} ms)"
            ),
            Self::Tampered => f.write_str("recording authentication failed (tampered or wrong key)"),
            Self::MissingAuditIdentity(field) => {
                write!(f, "audit identity field `{field}` must be non-empty")
            }
            Self::AuditIntegrity(msg) => write!(f, "audit log integrity violation: {msg}"),
            Self::Codec(msg) => write!(f, "recording codec error: {msg}"),
            Self::Io(msg) => write!(f, "privacy I/O error: {msg}"),
        }
    }
}

impl std::error::Error for PrivacyError {}
