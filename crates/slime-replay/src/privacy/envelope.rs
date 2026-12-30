//! Encrypted recording envelope (`SLMENC01`), retention TTL/purge, and hash-chained
//! tamper-evident access audit logging (`W06`).

use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::identity::sha256;
use crate::mini_json::{self, hex_decode, hex_encode, Json};

use super::crypto::{aead_open, aead_seal, ct_eq, zeroize_bytes, RecordingKey};
use super::PrivacyError;

pub const ENVELOPE_MAGIC: &[u8; 8] = b"SLMENC01";
pub const ENVELOPE_VERSION: u16 = 1;
pub const MAX_AAD_BYTES: usize = 64 * 1024;
pub const MAX_ENVELOPE_BYTES: usize = 64 * 1024 * 1024;

const FIXED_HEADER_LEN: usize = 8 + 2 + 2 + 8 + 12 + 8 + 8 + 1 + 4;
const TAG_LEN: usize = 16;
const MAX_AUDIT_FIELD_BYTES: usize = 256;

/// Recording payload type embedded in a `SLMENC01` header.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordingKind {
    RequestArchive = 1,
    Slimerun = 2,
    Tape = 3,
    Ring = 4,
    CrashSnapshot = 5,
    Log = 6,
    Raw = 7,
}

impl RecordingKind {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::RequestArchive),
            2 => Some(Self::Slimerun),
            3 => Some(Self::Tape),
            4 => Some(Self::Ring),
            5 => Some(Self::CrashSnapshot),
            6 => Some(Self::Log),
            7 => Some(Self::Raw),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::RequestArchive => "request_archive",
            Self::Slimerun => "slimerun",
            Self::Tape => "tape",
            Self::Ring => "ring",
            Self::CrashSnapshot => "crash_snapshot",
            Self::Log => "log",
            Self::Raw => "raw",
        }
    }
}

/// Retention lifetime policy attached to an encrypted recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TtlPolicy {
    pub created_at_ms: u64,
    pub ttl_ms: u64,
}

impl TtlPolicy {
    pub fn new(created_at_ms: u64, ttl_ms: u64) -> Result<Self, PrivacyError> {
        if ttl_ms == 0 {
            return Err(PrivacyError::InvalidEnvelope("ttl_ms must be > 0".to_owned()));
        }
        created_at_ms
            .checked_add(ttl_ms)
            .ok_or_else(|| PrivacyError::InvalidEnvelope("created_at_ms + ttl_ms overflows u64".to_owned()))?;
        Ok(Self {
            created_at_ms,
            ttl_ms,
        })
    }

    pub fn expires_at_ms(&self) -> u64 {
        self.created_at_ms.saturating_add(self.ttl_ms)
    }

    pub fn is_expired(&self, now_ms: u64) -> bool {
        now_ms >= self.expires_at_ms()
    }

    pub fn remaining_ms(&self, now_ms: u64) -> u64 {
        self.expires_at_ms().saturating_sub(now_ms)
    }
}

/// Authenticated (cleartext AAD-bound) header parsed from a `SLMENC01` envelope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnvelopeHeader {
    pub version: u16,
    pub flags: u16,
    pub key_id: [u8; 8],
    pub nonce: [u8; 12],
    pub created_at_ms: u64,
    pub expires_at_ms: u64,
    pub kind: RecordingKind,
    pub aad: Vec<u8>,
    pub ciphertext_len: u64,
}

impl EnvelopeHeader {
    pub fn is_expired(&self, now_ms: u64) -> bool {
        now_ms >= self.expires_at_ms
    }

    pub fn key_id_hex(&self) -> String {
        hex_encode(&self.key_id)
    }
}

/// Outcome logged in the tamper-evident access audit log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuditAction {
    Seal,
    OpenOk,
    OpenExpired,
    OpenBadKey,
    OpenTampered,
    OpenCorrupt,
    OpenUnauthorized,
    Purge,
}

impl AuditAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Seal => "seal",
            Self::OpenOk => "open_ok",
            Self::OpenExpired => "open_expired",
            Self::OpenBadKey => "open_bad_key",
            Self::OpenTampered => "open_tampered",
            Self::OpenCorrupt => "open_corrupt",
            Self::OpenUnauthorized => "open_unauthorized",
            Self::Purge => "purge",
        }
    }

    fn parse(raw: &str) -> Result<Self, PrivacyError> {
        match raw {
            "seal" => Ok(Self::Seal),
            "open_ok" => Ok(Self::OpenOk),
            "open_expired" => Ok(Self::OpenExpired),
            "open_bad_key" => Ok(Self::OpenBadKey),
            "open_tampered" => Ok(Self::OpenTampered),
            "open_corrupt" => Ok(Self::OpenCorrupt),
            "open_unauthorized" => Ok(Self::OpenUnauthorized),
            "purge" => Ok(Self::Purge),
            other => Err(PrivacyError::AuditIntegrity(format!(
                "unknown audit action `{other}`"
            ))),
        }
    }
}

struct AuditFields<'a> {
    seq: u64,
    timestamp_ms: u64,
    actor: &'a str,
    purpose: &'a str,
    recording_id: &'a str,
    key_id_hex: &'a str,
    action: AuditAction,
}

/// One hash-chained access log record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditEntry {
    pub seq: u64,
    pub timestamp_ms: u64,
    pub actor: String,
    pub purpose: String,
    pub recording_id: String,
    pub key_id_hex: String,
    pub action: AuditAction,
    pub prev_hash: [u8; 32],
    pub entry_hash: [u8; 32],
}

impl AuditEntry {
    fn compute_hash(fields: &AuditFields<'_>, prev_hash: &[u8; 32]) -> [u8; 32] {
        let mut msg = Vec::with_capacity(
            128 + fields.actor.len() + fields.purpose.len() + fields.recording_id.len(),
        );
        msg.extend_from_slice(b"slime-audit-v1\0");
        msg.extend_from_slice(&fields.seq.to_le_bytes());
        msg.extend_from_slice(&fields.timestamp_ms.to_le_bytes());
        for s in [
            fields.actor,
            fields.purpose,
            fields.recording_id,
            fields.key_id_hex,
            fields.action.as_str(),
        ] {
            msg.extend_from_slice(&(s.len() as u64).to_le_bytes());
            msg.extend_from_slice(s.as_bytes());
        }
        msg.extend_from_slice(prev_hash);
        sha256(&msg)
    }

    fn to_json_line(&self) -> String {
        Json::obj([
            ("seq", Json::Uint(self.seq)),
            ("timestamp_ms", Json::Uint(self.timestamp_ms)),
            ("actor", Json::s(&self.actor)),
            ("purpose", Json::s(&self.purpose)),
            ("recording_id", Json::s(&self.recording_id)),
            ("key_id", Json::s(&self.key_id_hex)),
            ("action", Json::s(self.action.as_str())),
            ("prev_hash", Json::s(hex_encode(&self.prev_hash))),
            ("entry_hash", Json::s(hex_encode(&self.entry_hash))),
        ])
        .to_compact()
    }

    fn from_json_line(line: &str) -> Result<Self, PrivacyError> {
        let j = mini_json::parse(line)
            .map_err(|e| PrivacyError::AuditIntegrity(format!("malformed audit JSON: {e}")))?;
        let seq = j
            .get("seq")
            .and_then(Json::as_u64)
            .ok_or_else(|| PrivacyError::AuditIntegrity("audit entry missing seq".to_owned()))?;
        let timestamp_ms = j
            .get("timestamp_ms")
            .and_then(Json::as_u64)
            .ok_or_else(|| PrivacyError::AuditIntegrity("audit entry missing timestamp_ms".to_owned()))?;
        let actor = req_str(&j, "actor")?;
        let purpose = req_str(&j, "purpose")?;
        let recording_id = req_str(&j, "recording_id")?;
        let key_id_hex = req_str(&j, "key_id")?;
        let action = AuditAction::parse(&req_str(&j, "action")?)?;
        let prev_hash = req_hash32(&j, "prev_hash")?;
        let entry_hash = req_hash32(&j, "entry_hash")?;
        Ok(Self {
            seq,
            timestamp_ms,
            actor,
            purpose,
            recording_id,
            key_id_hex,
            action,
            prev_hash,
            entry_hash,
        })
    }
}

fn req_str(j: &Json, key: &str) -> Result<String, PrivacyError> {
    j.get(key)
        .and_then(Json::as_str)
        .map(str::to_owned)
        .ok_or_else(|| PrivacyError::AuditIntegrity(format!("audit entry missing `{key}`")))
}

fn req_hash32(j: &Json, key: &str) -> Result<[u8; 32], PrivacyError> {
    let hex = req_str(j, key)?;
    let bytes = hex_decode(&hex)
        .map_err(|e| PrivacyError::AuditIntegrity(format!("bad `{key}` hex: {e}")))?;
    bytes
        .try_into()
        .map_err(|_| PrivacyError::AuditIntegrity(format!("`{key}` must be 32 bytes")))
}

fn validate_audit_text(field: &'static str, value: &str) -> Result<(), PrivacyError> {
    if value.trim().is_empty() {
        return Err(PrivacyError::MissingAuditIdentity(field));
    }
    if value.len() > MAX_AUDIT_FIELD_BYTES {
        return Err(PrivacyError::AuditIntegrity(format!(
            "`{field}` exceeds {MAX_AUDIT_FIELD_BYTES} bytes"
        )));
    }
    if value.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(PrivacyError::AuditIntegrity(format!(
            "`{field}` contains control characters"
        )));
    }
    Ok(())
}

/// Append-only hash-chained access log recording every seal, open, denial, and purge event.
#[derive(Clone, Debug, Default)]
pub struct AccessAuditLog {
    entries: Vec<AuditEntry>,
    path: Option<PathBuf>,
}

impl AccessAuditLog {
    pub fn in_memory() -> Self {
        Self::default()
    }

    /// Creates or loads an append-only hash-chained JSONL audit log file.
    pub fn open_file(path: impl Into<PathBuf>) -> Result<Self, PrivacyError> {
        let path = path.into();
        let mut log = Self {
            entries: Vec::new(),
            path: Some(path.clone()),
        };
        if path.exists() {
            let text = fs::read_to_string(&path)
                .map_err(|e| PrivacyError::Io(format!("read audit log: {e}")))?;
            for line in text.lines() {
                if line.trim().is_empty() {
                    continue;
                }
                log.entries.push(AuditEntry::from_json_line(line)?);
            }
            log.verify_chain()?;
        }
        Ok(log)
    }

    pub fn entries(&self) -> &[AuditEntry] {
        &self.entries
    }

    /// Records a new audit event, persisting and fsyncing immediately when file-backed.
    pub fn record(
        &mut self,
        timestamp_ms: u64,
        actor: &str,
        purpose: &str,
        recording_id: &str,
        key_id_hex: &str,
        action: AuditAction,
    ) -> Result<AuditEntry, PrivacyError> {
        validate_audit_text("actor", actor)?;
        validate_audit_text("purpose", purpose)?;
        validate_audit_text("recording_id", recording_id)?;
        let (seq, prev_hash) = match self.entries.last() {
            Some(prev) => (prev.seq.saturating_add(1), prev.entry_hash),
            None => (1, [0u8; 32]),
        };
        let entry_hash = AuditEntry::compute_hash(
            &AuditFields {
                seq,
                timestamp_ms,
                actor,
                purpose,
                recording_id,
                key_id_hex,
                action,
            },
            &prev_hash,
        );
        let entry = AuditEntry {
            seq,
            timestamp_ms,
            actor: actor.to_owned(),
            purpose: purpose.to_owned(),
            recording_id: recording_id.to_owned(),
            key_id_hex: key_id_hex.to_owned(),
            action,
            prev_hash,
            entry_hash,
        };
        if let Some(path) = &self.path {
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent)
                        .map_err(|e| PrivacyError::Io(format!("create audit dir: {e}")))?;
                }
            }
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .map_err(|e| PrivacyError::Io(format!("open audit log: {e}")))?;
            let line = format!("{}\n", entry.to_json_line());
            file.write_all(line.as_bytes())
                .map_err(|e| PrivacyError::Io(format!("write audit log: {e}")))?;
            file.sync_all()
                .map_err(|e| PrivacyError::Io(format!("sync audit log: {e}")))?;
        }
        self.entries.push(entry.clone());
        Ok(entry)
    }

    /// Recomputes and verifies the entire hash chain from genesis (`seq == 1`).
    pub fn verify_chain(&self) -> Result<(), PrivacyError> {
        let mut expected_seq = 1u64;
        let mut expected_prev = [0u8; 32];
        for entry in &self.entries {
            if entry.seq != expected_seq {
                return Err(PrivacyError::AuditIntegrity(format!(
                    "sequence gap or reorder: expected {expected_seq}, got {}",
                    entry.seq
                )));
            }
            if !ct_eq(&entry.prev_hash, &expected_prev) {
                return Err(PrivacyError::AuditIntegrity(format!(
                    "prev_hash mismatch at seq {}",
                    entry.seq
                )));
            }
            let want = AuditEntry::compute_hash(
                &AuditFields {
                    seq: entry.seq,
                    timestamp_ms: entry.timestamp_ms,
                    actor: &entry.actor,
                    purpose: &entry.purpose,
                    recording_id: &entry.recording_id,
                    key_id_hex: &entry.key_id_hex,
                    action: entry.action,
                },
                &entry.prev_hash,
            );
            if !ct_eq(&entry.entry_hash, &want) {
                return Err(PrivacyError::AuditIntegrity(format!(
                    "entry_hash mismatch at seq {}",
                    entry.seq
                )));
            }
            expected_prev = entry.entry_hash;
            expected_seq = expected_seq.saturating_add(1);
        }
        Ok(())
    }

    /// Renders the log as canonical newline-delimited JSON.
    pub fn to_jsonl(&self) -> String {
        let mut out = String::new();
        for entry in &self.entries {
            out.push_str(&entry.to_json_line());
            out.push('\n');
        }
        out
    }
}

fn encode_aad_payload(recording_id: &str, user_aad: &[u8]) -> Result<Vec<u8>, PrivacyError> {
    if recording_id.len() > u16::MAX as usize {
        return Err(PrivacyError::InvalidEnvelope("recording_id too long".to_owned()));
    }
    let total = 2 + recording_id.len() + user_aad.len();
    if total > MAX_AAD_BYTES {
        return Err(PrivacyError::InvalidEnvelope(format!(
            "AAD length {total} exceeds {MAX_AAD_BYTES}"
        )));
    }
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&(recording_id.len() as u16).to_le_bytes());
    out.extend_from_slice(recording_id.as_bytes());
    out.extend_from_slice(user_aad);
    Ok(out)
}

fn extract_recording_id(aad: &[u8]) -> String {
    if aad.len() < 2 {
        return "<unknown>".to_owned();
    }
    let len = u16::from_le_bytes([aad[0], aad[1]]) as usize;
    if 2 + len > aad.len() {
        return "<corrupt>".to_owned();
    }
    std::str::from_utf8(&aad[2..2 + len])
        .ok()
        .filter(|s| !s.trim().is_empty() && !s.bytes().any(|b| b < 0x20 || b == 0x7f))
        .unwrap_or("<invalid>")
        .to_owned()
}

/// Encrypts `plaintext` into a `SLMENC01` envelope bound to `ttl`, `recording_id`, and `aad`,
/// logging `AuditAction::Seal`.
#[allow(clippy::too_many_arguments)]
pub fn seal_envelope(
    plaintext: &[u8],
    kind: RecordingKind,
    key: &RecordingKey,
    nonce: [u8; 12],
    ttl: TtlPolicy,
    recording_id: &str,
    user_aad: &[u8],
    actor: &str,
    purpose: &str,
    audit_log: &mut AccessAuditLog,
) -> Result<Vec<u8>, PrivacyError> {
    validate_audit_text("actor", actor)?;
    validate_audit_text("purpose", purpose)?;
    validate_audit_text("recording_id", recording_id)?;
    if plaintext.len() > MAX_ENVELOPE_BYTES {
        return Err(PrivacyError::InvalidEnvelope(format!(
            "plaintext ({} bytes) exceeds {MAX_ENVELOPE_BYTES}",
            plaintext.len()
        )));
    }
    let aad = encode_aad_payload(recording_id, user_aad)?;
    let expires_at_ms = ttl.expires_at_ms();

    let mut header_bytes = Vec::with_capacity(FIXED_HEADER_LEN + aad.len());
    header_bytes.extend_from_slice(ENVELOPE_MAGIC);
    header_bytes.extend_from_slice(&ENVELOPE_VERSION.to_le_bytes());
    header_bytes.extend_from_slice(&0u16.to_le_bytes()); // flags
    header_bytes.extend_from_slice(&key.key_id());
    header_bytes.extend_from_slice(&nonce);
    header_bytes.extend_from_slice(&ttl.created_at_ms.to_le_bytes());
    header_bytes.extend_from_slice(&expires_at_ms.to_le_bytes());
    header_bytes.push(kind as u8);
    header_bytes.extend_from_slice(&(aad.len() as u32).to_le_bytes());
    header_bytes.extend_from_slice(&aad);

    let (ct, tag) = aead_seal(key.expose_bytes(), &nonce, &header_bytes, plaintext);
    let total = header_bytes.len() + 8 + ct.len() + TAG_LEN;
    if total > MAX_ENVELOPE_BYTES + FIXED_HEADER_LEN + MAX_AAD_BYTES + 24 {
        return Err(PrivacyError::InvalidEnvelope("sealed envelope exceeds size limit".to_owned()));
    }
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&header_bytes);
    out.extend_from_slice(&(ct.len() as u64).to_le_bytes());
    out.extend_from_slice(&ct);
    out.extend_from_slice(&tag);

    audit_log.record(
        ttl.created_at_ms,
        actor,
        purpose,
        recording_id,
        &key.key_id_hex(),
        AuditAction::Seal,
    )?;
    Ok(out)
}

/// Parses only the cleartext authenticated header of a `SLMENC01` file without decrypting.
pub fn peek_envelope_header(bytes: &[u8]) -> Result<EnvelopeHeader, PrivacyError> {
    if bytes.len() < FIXED_HEADER_LEN || !bytes.starts_with(ENVELOPE_MAGIC) {
        return Err(PrivacyError::InvalidEnvelope(
            "invalid SLMENC01 magic or truncated header".to_owned(),
        ));
    }
    let version = u16::from_le_bytes([bytes[8], bytes[9]]);
    if version != ENVELOPE_VERSION {
        return Err(PrivacyError::InvalidEnvelope(format!(
            "unsupported SLMENC01 version {version}"
        )));
    }
    let flags = u16::from_le_bytes([bytes[10], bytes[11]]);
    if flags != 0 {
        return Err(PrivacyError::InvalidEnvelope(format!(
            "unsupported SLMENC01 flags {flags:#x}"
        )));
    }
    let mut key_id = [0u8; 8];
    key_id.copy_from_slice(&bytes[12..20]);
    let mut nonce = [0u8; 12];
    nonce.copy_from_slice(&bytes[20..32]);
    let created_at_ms = u64::from_le_bytes(
        bytes[32..40]
            .try_into()
            .map_err(|_| PrivacyError::InvalidEnvelope("bad created_at_ms".to_owned()))?,
    );
    let expires_at_ms = u64::from_le_bytes(
        bytes[40..48]
            .try_into()
            .map_err(|_| PrivacyError::InvalidEnvelope("bad expires_at_ms".to_owned()))?,
    );
    if expires_at_ms <= created_at_ms {
        return Err(PrivacyError::InvalidEnvelope(
            "expires_at_ms must be greater than created_at_ms".to_owned(),
        ));
    }
    let kind = RecordingKind::from_u8(bytes[48]).ok_or_else(|| {
        PrivacyError::InvalidEnvelope(format!("unknown recording kind {}", bytes[48]))
    })?;
    let aad_len = u32::from_le_bytes([bytes[49], bytes[50], bytes[51], bytes[52]]) as usize;
    if aad_len > MAX_AAD_BYTES {
        return Err(PrivacyError::InvalidEnvelope(format!(
            "aad_len {aad_len} exceeds {MAX_AAD_BYTES}"
        )));
    }
    let aad_end = FIXED_HEADER_LEN
        .checked_add(aad_len)
        .ok_or_else(|| PrivacyError::InvalidEnvelope("header length overflow".to_owned()))?;
    let ct_len_end = aad_end
        .checked_add(8)
        .ok_or_else(|| PrivacyError::InvalidEnvelope("header length overflow".to_owned()))?;
    if bytes.len() < ct_len_end {
        return Err(PrivacyError::InvalidEnvelope("truncated AAD or ciphertext length".to_owned()));
    }
    let ciphertext_len = u64::from_le_bytes(
        bytes[aad_end..ct_len_end]
            .try_into()
            .map_err(|_| PrivacyError::InvalidEnvelope("bad ciphertext_len".to_owned()))?,
    );
    if ciphertext_len > MAX_ENVELOPE_BYTES as u64 {
        return Err(PrivacyError::InvalidEnvelope(format!(
            "ciphertext_len {ciphertext_len} exceeds {MAX_ENVELOPE_BYTES}"
        )));
    }
    Ok(EnvelopeHeader {
        version,
        flags,
        key_id,
        nonce,
        created_at_ms,
        expires_at_ms,
        kind,
        aad: bytes[FIXED_HEADER_LEN..aad_end].to_vec(),
        ciphertext_len,
    })
}

/// Opens and authenticates a `SLMENC01` envelope, enforcing TTL expiry and logging every
/// attempt (succeeded or denied) in `audit_log`.
pub fn open_envelope(
    bytes: &[u8],
    key: &RecordingKey,
    now_ms: u64,
    actor: &str,
    purpose: &str,
    audit_log: &mut AccessAuditLog,
) -> Result<(EnvelopeHeader, Vec<u8>), PrivacyError> {
    if actor.trim().is_empty() || purpose.trim().is_empty() {
        let rec_id = peek_envelope_header(bytes)
            .map(|h| extract_recording_id(&h.aad))
            .unwrap_or_else(|_| "<unknown>".to_owned());
        let safe_actor = if actor.trim().is_empty() { "<missing>" } else { actor };
        let safe_purpose = if purpose.trim().is_empty() { "<missing>" } else { purpose };
        let _ = audit_log.record(
            now_ms,
            safe_actor,
            safe_purpose,
            &rec_id,
            &key.key_id_hex(),
            AuditAction::OpenUnauthorized,
        );
        return Err(PrivacyError::MissingAuditIdentity(if actor.trim().is_empty() {
            "actor"
        } else {
            "purpose"
        }));
    }
    validate_audit_text("actor", actor)?;
    validate_audit_text("purpose", purpose)?;

    let header = match peek_envelope_header(bytes) {
        Ok(h) => h,
        Err(e) => {
            audit_log.record(
                now_ms,
                actor,
                purpose,
                "<corrupt>",
                "0000000000000000",
                AuditAction::OpenCorrupt,
            )?;
            return Err(e);
        }
    };
    let recording_id = extract_recording_id(&header.aad);
    let header_end = FIXED_HEADER_LEN + header.aad.len();
    let ct_start = header_end + 8;
    let ct_end = ct_start
        .checked_add(header.ciphertext_len as usize)
        .ok_or_else(|| PrivacyError::InvalidEnvelope("ciphertext range overflow".to_owned()))?;
    let total_expected = ct_end
        .checked_add(TAG_LEN)
        .ok_or_else(|| PrivacyError::InvalidEnvelope("envelope range overflow".to_owned()))?;
    if bytes.len() != total_expected {
        audit_log.record(
            now_ms,
            actor,
            purpose,
            &recording_id,
            &header.key_id_hex(),
            AuditAction::OpenCorrupt,
        )?;
        return Err(PrivacyError::InvalidEnvelope(format!(
            "envelope length mismatch: expected {total_expected}, got {}",
            bytes.len()
        )));
    }
    if !ct_eq(&header.key_id, &key.key_id()) {
        audit_log.record(
            now_ms,
            actor,
            purpose,
            &recording_id,
            &key.key_id_hex(),
            AuditAction::OpenBadKey,
        )?;
        return Err(PrivacyError::BadKey {
            expected: header.key_id_hex(),
            actual: key.key_id_hex(),
        });
    }
    if header.is_expired(now_ms) {
        audit_log.record(
            now_ms,
            actor,
            purpose,
            &recording_id,
            &header.key_id_hex(),
            AuditAction::OpenExpired,
        )?;
        return Err(PrivacyError::Expired {
            expires_at_ms: header.expires_at_ms,
            now_ms,
        });
    }
    let tag: [u8; TAG_LEN] = bytes[ct_end..ct_end + TAG_LEN]
        .try_into()
        .map_err(|_| PrivacyError::InvalidEnvelope("truncated Poly1305 tag".to_owned()))?;
    let plaintext = match aead_open(
        key.expose_bytes(),
        &header.nonce,
        &bytes[..header_end],
        &bytes[ct_start..ct_end],
        &tag,
    ) {
        Ok(pt) => pt,
        Err(PrivacyError::Tampered) => {
            audit_log.record(
                now_ms,
                actor,
                purpose,
                &recording_id,
                &header.key_id_hex(),
                AuditAction::OpenTampered,
            )?;
            return Err(PrivacyError::Tampered);
        }
        Err(e) => return Err(e),
    };
    audit_log.record(
        now_ms,
        actor,
        purpose,
        &recording_id,
        &header.key_id_hex(),
        AuditAction::OpenOk,
    )?;
    Ok((header, plaintext))
}

/// Selects the matching key from `keyring` by `key_id` and opens the envelope.
pub fn open_envelope_with_keyring(
    bytes: &[u8],
    keyring: &[RecordingKey],
    now_ms: u64,
    actor: &str,
    purpose: &str,
    audit_log: &mut AccessAuditLog,
) -> Result<(EnvelopeHeader, Vec<u8>), PrivacyError> {
    if actor.trim().is_empty() || purpose.trim().is_empty() {
        let rec_id = peek_envelope_header(bytes)
            .map(|h| extract_recording_id(&h.aad))
            .unwrap_or_else(|_| "<unknown>".to_owned());
        let safe_actor = if actor.trim().is_empty() { "<missing>" } else { actor };
        let safe_purpose = if purpose.trim().is_empty() { "<missing>" } else { purpose };
        let key_hex = peek_envelope_header(bytes)
            .map(|h| h.key_id_hex())
            .unwrap_or_else(|_| "0000000000000000".to_owned());
        let _ = audit_log.record(
            now_ms,
            safe_actor,
            safe_purpose,
            &rec_id,
            &key_hex,
            AuditAction::OpenUnauthorized,
        );
        return Err(PrivacyError::MissingAuditIdentity(if actor.trim().is_empty() {
            "actor"
        } else {
            "purpose"
        }));
    }
    validate_audit_text("actor", actor)?;
    validate_audit_text("purpose", purpose)?;

    let header = peek_envelope_header(bytes).inspect_err(|_| {
        let _ = audit_log.record(
            now_ms,
            actor,
            purpose,
            "<corrupt>",
            "0000000000000000",
            AuditAction::OpenCorrupt,
        );
    })?;
    let Some(key) = keyring.iter().find(|k| ct_eq(&k.key_id(), &header.key_id)) else {
        let rec_id = extract_recording_id(&header.aad);
        audit_log.record(
            now_ms,
            actor,
            purpose,
            &rec_id,
            &header.key_id_hex(),
            AuditAction::OpenBadKey,
        )?;
        return Err(PrivacyError::BadKey {
            expected: header.key_id_hex(),
            actual: "<not_in_keyring>".to_owned(),
        });
    };
    open_envelope(bytes, key, now_ms, actor, purpose, audit_log)
}

/// Summary returned by [`purge_expired_dir`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PurgeReport {
    pub scanned: usize,
    pub purged: Vec<PathBuf>,
    pub retained: Vec<PathBuf>,
    pub skipped_corrupt: Vec<PathBuf>,
    pub skipped_symlinks: Vec<PathBuf>,
}

/// Scans `dir` for `SLMENC01` files, wipes (zero-overwrites) and removes expired files,
/// skips symlinks and corrupt `SLMENC01` files without aborting the sweep, and logs an
/// `AuditAction::Purge` entry for each deleted recording.
pub fn purge_expired_dir(
    dir: &Path,
    now_ms: u64,
    actor: &str,
    audit_log: &mut AccessAuditLog,
) -> Result<PurgeReport, PrivacyError> {
    validate_audit_text("actor", actor)?;
    let mut report = PurgeReport::default();
    let entries = fs::read_dir(dir)
        .map_err(|e| PrivacyError::Io(format!("read dir {}: {e}", dir.display())))?;
    for item in entries {
        let entry = item.map_err(|e| PrivacyError::Io(format!("dir entry: {e}")))?;
        let path = entry.path();
        let ftype = entry
            .file_type()
            .map_err(|e| PrivacyError::Io(format!("file_type {}: {e}", path.display())))?;
        if ftype.is_symlink() {
            report.skipped_symlinks.push(path);
            continue;
        }
        if !ftype.is_file() {
            continue;
        }
        let file_len = entry
            .metadata()
            .map_err(|e| PrivacyError::Io(format!("stat: {e}")))?
            .len() as usize;
        if file_len < ENVELOPE_MAGIC.len() {
            continue;
        }
        let mut f = fs::File::open(&path)
            .map_err(|e| PrivacyError::Io(format!("open {}: {e}", path.display())))?;
        let mut hdr_buf = vec![0u8; (FIXED_HEADER_LEN + MAX_AAD_BYTES + 8).min(file_len)];
        if f.read_exact(&mut hdr_buf).is_err() {
            report.skipped_corrupt.push(path);
            continue;
        }
        drop(f);
        if !hdr_buf.starts_with(ENVELOPE_MAGIC) {
            continue;
        }
        report.scanned += 1;
        let Ok(header) = peek_envelope_header(&hdr_buf) else {
            report.skipped_corrupt.push(path);
            continue;
        };
        if header.is_expired(now_ms) {
            let rec_id = extract_recording_id(&header.aad);
            zero_wipe_file(&path)?;
            fs::remove_file(&path)
                .map_err(|e| PrivacyError::Io(format!("unlink {}: {e}", path.display())))?;
            audit_log.record(
                now_ms,
                actor,
                "retention_purge",
                &rec_id,
                &header.key_id_hex(),
                AuditAction::Purge,
            )?;
            report.purged.push(path);
        } else {
            report.retained.push(path);
        }
    }
    Ok(report)
}

fn zero_wipe_file(path: &Path) -> Result<(), PrivacyError> {
    let mut f = OpenOptions::new()
        .write(true)
        .open(path)
        .map_err(|e| PrivacyError::Io(format!("open for wipe {}: {e}", path.display())))?;
    let mut remaining = f
        .metadata()
        .map_err(|e| PrivacyError::Io(format!("stat for wipe: {e}")))?
        .len();
    let mut zeros = vec![0u8; 64 * 1024];
    f.seek(SeekFrom::Start(0))
        .map_err(|e| PrivacyError::Io(format!("seek for wipe: {e}")))?;
    while remaining > 0 {
        let take = remaining.min(zeros.len() as u64) as usize;
        f.write_all(&zeros[..take])
            .map_err(|e| PrivacyError::Io(format!("wipe write: {e}")))?;
        remaining -= take as u64;
    }
    f.sync_all()
        .map_err(|e| PrivacyError::Io(format!("wipe sync: {e}")))?;
    zeroize_bytes(&mut zeros);
    Ok(())
}
