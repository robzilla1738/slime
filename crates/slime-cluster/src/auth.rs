//! Authenticated & encrypted `SLMCLST2` session framing (zero unsafe, zero deps):
//! RFC 2104 HMAC-SHA256 + SHA-256 CTR keystream Encrypt-then-MAC using direction-
//! separated subkeys (`dir=0` coord->worker, `dir=1` worker->coord), unique
//! `(dir, frame_type, epoch, rank, seq)` nonces, per-session derived keys,
//! constant-time tag verification, and mutual peer-identity challenge proofs.

use crate::sha256::sha256_bytes;
use crate::wire::{Frame, FrameType, LinkAccounting, WireError, HEADER_LEN, MAX_FRAME_BYTES, TRAILER_LEN};
use std::io::{Read, Write};

pub const MAGIC_V2: &[u8; 8] = b"SLMCLST2";
pub const WIRE_VERSION_V2: u8 = 2;
pub const DIR_C2W: u8 = 0;
pub const DIR_W2C: u8 = 1;

#[derive(Clone)]
pub struct SessionKey(pub [u8; 32]);

impl SessionKey {
    pub fn from_hex(hex: &str) -> Result<Self, String> {
        let s = hex.trim();
        if s.len() != 64 {
            return Err("E_AUTH_KEY: expected 64 hex chars (32 bytes)".to_string());
        }
        let mut out = [0u8; 32];
        let b = s.as_bytes();
        for i in 0..32 {
            let hi = hex_nibble(b[i * 2])?;
            let lo = hex_nibble(b[i * 2 + 1])?;
            out[i] = (hi << 4) | lo;
        }
        Ok(Self(out))
    }

    pub fn enc_subkey(&self, dir: u8) -> [u8; 32] {
        let label = if dir == DIR_W2C {
            b"slime-cluster-v2-enc-w2c"
        } else {
            b"slime-cluster-v2-enc-c2w"
        };
        hmac_sha256(&self.0, label)
    }

    pub fn mac_subkey(&self) -> [u8; 32] {
        hmac_sha256(&self.0, b"slime-cluster-v2-mac")
    }

    /// Derives a fresh per-session key from the master key and handshake challenge nonce.
    pub fn derive_session(&self, challenge: &[u8; 16]) -> Self {
        let mut msg = [0u8; 40];
        msg[0..24].copy_from_slice(b"slime-cluster-v2-session");
        msg[24..40].copy_from_slice(challenge);
        Self(hmac_sha256(&self.0, &msg))
    }
}

fn hex_nibble(c: u8) -> Result<u8, String> {
    match c {
        b'0'..=b'9' => Ok(c - b'0'),
        b'a'..=b'f' => Ok(c - b'a' + 10),
        b'A'..=b'F' => Ok(c - b'A' + 10),
        _ => Err("E_AUTH_KEY: invalid hex character".to_string()),
    }
}

#[inline]
fn default_dir(ft: FrameType) -> u8 {
    match ft {
        FrameType::GradFixedI128 | FrameType::MlBatchResult => DIR_W2C,
        _ => DIR_C2W,
    }
}

/// RFC 2104 HMAC-SHA256.
pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut k_block = [0u8; 64];
    if key.len() > 64 {
        let h = sha256_bytes(key);
        k_block[..32].copy_from_slice(&h);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= k_block[i];
        opad[i] ^= k_block[i];
    }
    let mut inner = Vec::with_capacity(64 + msg.len());
    inner.extend_from_slice(&ipad);
    inner.extend_from_slice(msg);
    let inner_hash = sha256_bytes(&inner);
    let mut outer = [0u8; 96];
    outer[..64].copy_from_slice(&opad);
    outer[64..96].copy_from_slice(&inner_hash);
    sha256_bytes(&outer)
}

/// Constant-time 32-byte tag comparison.
#[inline]
pub fn ct_eq32(a: &[u8], b: &[u8]) -> bool {
    if a.len() != 32 || b.len() != 32 {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

/// Mutual peer identity proof binding session key, peer role/rank, and challenge nonce.
pub fn peer_auth_proof(key: &SessionKey, peer_id: &str, challenge: &[u8; 16]) -> [u8; 32] {
    let mk = key.mac_subkey();
    let mut buf = Vec::with_capacity(peer_id.len() + 17);
    buf.extend_from_slice(peer_id.as_bytes());
    buf.push(0);
    buf.extend_from_slice(challenge);
    hmac_sha256(&mk, &buf)
}

pub fn verify_peer_auth_proof(
    key: &SessionKey,
    peer_id: &str,
    challenge: &[u8; 16],
    proof: &[u8],
) -> Result<(), WireError> {
    let exp = peer_auth_proof(key, peer_id, challenge);
    if !ct_eq32(proof, &exp) {
        return Err(WireError::ChecksumMismatch);
    }
    Ok(())
}

/// Reads `N` cryptographically strong random bytes from the OS CSPRNG without `unsafe`.
#[cfg(unix)]
pub fn os_random_bytes<const N: usize>() -> Result<[u8; N], String> {
    let mut file = std::fs::File::open("/dev/urandom")
        .map_err(|e| format!("OS CSPRNG unavailable (/dev/urandom): {e}"))?;
    let mut out = [0u8; N];
    file.read_exact(&mut out)
        .map_err(|e| format!("OS CSPRNG unavailable (read /dev/urandom): {e}"))?;
    Ok(out)
}

#[cfg(not(unix))]
pub fn os_random_bytes<const N: usize>() -> Result<[u8; N], String> {
    Err("OS CSPRNG source not configured for this platform without platform bindings".to_owned())
}

/// Generates a fresh 256-bit `SessionKey` from the OS CSPRNG.
pub fn generate_session_key() -> Result<SessionKey, String> {
    Ok(SessionKey(os_random_bytes::<32>()?))
}

/// Generates a fresh 16-byte per-session challenge from the OS CSPRNG mixed with
/// domain separation (`rank`, `extra_salt`) via SHA-256. Fails closed if OS entropy fails.
pub fn try_fresh_session_challenge(rank: u32, extra_salt: u64) -> Result<[u8; 16], String> {
    let entropy = os_random_bytes::<32>()?;
    let mut material = [0u8; 32 + 26 + 4 + 8];
    material[0..32].copy_from_slice(&entropy);
    material[32..58].copy_from_slice(b"slime-cluster-v2-challenge");
    material[58..62].copy_from_slice(&rank.to_le_bytes());
    material[62..70].copy_from_slice(&extra_salt.to_le_bytes());
    let h = sha256_bytes(&material);
    Ok(h[0..16].try_into().expect("16-byte nonce"))
}

/// Generates a fresh 16-byte per-session challenge from the OS CSPRNG (panics if unavailable).
pub fn fresh_session_challenge(rank: u32, extra_salt: u64) -> [u8; 16] {
    try_fresh_session_challenge(rank, extra_salt).expect("OS CSPRNG unavailable")
}

fn xor_sha256_ctr(
    enc_key: &[u8; 32],
    dir: u8,
    frame_type: u8,
    epoch: u64,
    rank: u32,
    seq: u64,
    data: &mut [u8],
) {
    let mut block_idx = 0u64;
    let mut pos = 0usize;
    let mut seed = [0u8; 32 + 2 + 8 + 4 + 8 + 8];
    seed[0..32].copy_from_slice(enc_key);
    seed[32] = dir;
    seed[33] = frame_type;
    seed[34..42].copy_from_slice(&epoch.to_le_bytes());
    seed[42..46].copy_from_slice(&rank.to_le_bytes());
    seed[46..54].copy_from_slice(&seq.to_le_bytes());
    while pos < data.len() {
        seed[54..62].copy_from_slice(&block_idx.to_le_bytes());
        let ks = sha256_bytes(&seed);
        let take = (data.len() - pos).min(32);
        for i in 0..take {
            data[pos + i] ^= ks[i];
        }
        pos += take;
        block_idx += 1;
    }
}

/// Encrypts and authenticates a `Frame` as `SLMCLST2` with explicit direction byte (`DIR_C2W` / `DIR_W2C`).
pub fn seal_frame_v2_dir(frame: &Frame, key: &SessionKey, dir: u8) -> Result<Vec<u8>, WireError> {
    if dir > 1 {
        return Err(WireError::UnsupportedVersion(dir));
    }
    if frame.payload.len() > MAX_FRAME_BYTES {
        return Err(WireError::FrameTooLarge(frame.payload.len()));
    }
    let ek = key.enc_subkey(dir);
    let mk = key.mac_subkey();
    let mut ct = frame.payload.clone();
    xor_sha256_ctr(&ek, dir, frame.frame_type as u8, frame.epoch, frame.rank, frame.seq, &mut ct);

    let mut out = Vec::with_capacity(HEADER_LEN + ct.len() + TRAILER_LEN);
    out.extend_from_slice(MAGIC_V2);
    out.push(WIRE_VERSION_V2);
    out.push(frame.frame_type as u8);
    out.push(dir); // authenticated direction byte (0=c2w, 1=w2c)
    out.push(0u8); // reserved flag byte must be 0
    out.extend_from_slice(&frame.epoch.to_le_bytes());
    out.extend_from_slice(&frame.rank.to_le_bytes());
    out.extend_from_slice(&frame.seq.to_le_bytes());
    out.extend_from_slice(&(ct.len() as u32).to_le_bytes());
    out.extend_from_slice(&ct);
    let tag = hmac_sha256(&mk, &out);
    out.extend_from_slice(&tag);
    Ok(out)
}

pub fn seal_frame_v2(frame: &Frame, key: &SessionKey) -> Result<Vec<u8>, WireError> {
    seal_frame_v2_dir(frame, key, default_dir(frame.frame_type))
}

/// Verifies `SLMCLST2` magic/version/type/direction/HMAC-SHA256 tag (rejecting plaintext
/// `SLMCLST1` downgrade!), then decrypts the payload.
pub fn open_frame_v2_expected_dir(
    raw: &[u8],
    key: &SessionKey,
    expected_dir: Option<u8>,
) -> Result<Frame, WireError> {
    if raw.len() < HEADER_LEN + TRAILER_LEN {
        return Err(WireError::Truncated);
    }
    if &raw[0..8] != MAGIC_V2 {
        return Err(WireError::BadMagic);
    }
    if raw[8] != WIRE_VERSION_V2 {
        return Err(WireError::UnsupportedVersion(raw[8]));
    }
    let frame_type = FrameType::from_u8(raw[9])?;
    let dir = raw[10];
    if dir > 1 || raw[11] != 0 {
        return Err(WireError::UnsupportedVersion(raw[8]));
    }
    if let Some(exp) = expected_dir {
        if dir != exp {
            return Err(WireError::ChecksumMismatch);
        }
    }
    let epoch = u64::from_le_bytes(raw[12..20].try_into().expect("8-byte epoch"));
    let rank = u32::from_le_bytes(raw[20..24].try_into().expect("4-byte rank"));
    let seq = u64::from_le_bytes(raw[24..32].try_into().expect("8-byte seq"));
    let ct_len = u32::from_le_bytes(raw[32..36].try_into().expect("4-byte ct_len")) as usize;
    if ct_len > MAX_FRAME_BYTES {
        return Err(WireError::FrameTooLarge(ct_len));
    }
    let expected = HEADER_LEN
        .checked_add(ct_len)
        .and_then(|v| v.checked_add(TRAILER_LEN))
        .ok_or(WireError::FrameTooLarge(ct_len))?;
    if raw.len() != expected {
        return Err(WireError::Truncated);
    }
    let body = &raw[..HEADER_LEN + ct_len];
    let tag_got = &raw[HEADER_LEN + ct_len..];
    let mk = key.mac_subkey();
    let tag_exp = hmac_sha256(&mk, body);
    if !ct_eq32(tag_got, &tag_exp) {
        return Err(WireError::ChecksumMismatch);
    }
    let ek = key.enc_subkey(dir);
    let mut pt = raw[HEADER_LEN..HEADER_LEN + ct_len].to_vec();
    xor_sha256_ctr(&ek, dir, frame_type as u8, epoch, rank, seq, &mut pt);
    Ok(Frame {
        frame_type,
        epoch,
        rank,
        seq,
        payload: pt,
    })
}

pub fn open_frame_v2(raw: &[u8], key: &SessionKey) -> Result<Frame, WireError> {
    open_frame_v2_expected_dir(raw, key, None)
}

pub fn write_frame_v2_dir<W: Write>(
    w: &mut W,
    frame: &Frame,
    key: &SessionKey,
    dir: u8,
) -> Result<usize, WireError> {
    let bytes = seal_frame_v2_dir(frame, key, dir)?;
    w.write_all(&bytes)
        .map_err(|e| WireError::Io(e.to_string()))?;
    w.flush().map_err(|e| WireError::Io(e.to_string()))?;
    Ok(bytes.len())
}

pub fn write_frame_v2<W: Write>(
    w: &mut W,
    frame: &Frame,
    key: &SessionKey,
) -> Result<usize, WireError> {
    write_frame_v2_dir(w, frame, key, default_dir(frame.frame_type))
}

pub fn read_frame_v2_expected_dir<R: Read>(
    r: &mut R,
    key: &SessionKey,
    expected_dir: Option<u8>,
) -> Result<(Frame, usize), WireError> {
    let mut hdr = [0u8; HEADER_LEN];
    r.read_exact(&mut hdr).map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            WireError::Truncated
        } else {
            WireError::Io(e.to_string())
        }
    })?;
    if &hdr[0..8] != MAGIC_V2 {
        return Err(WireError::BadMagic);
    }
    if hdr[8] != WIRE_VERSION_V2 {
        return Err(WireError::UnsupportedVersion(hdr[8]));
    }
    let _ = FrameType::from_u8(hdr[9])?;
    if hdr[10] > 1 || hdr[11] != 0 {
        return Err(WireError::UnsupportedVersion(hdr[8]));
    }
    let ct_len = u32::from_le_bytes(hdr[32..36].try_into().expect("4-byte ct_len")) as usize;
    if ct_len > MAX_FRAME_BYTES {
        return Err(WireError::FrameTooLarge(ct_len));
    }
    let mut full = Vec::with_capacity(HEADER_LEN + ct_len + TRAILER_LEN);
    full.extend_from_slice(&hdr);
    let mut rest = vec![0u8; ct_len + TRAILER_LEN];
    r.read_exact(&mut rest).map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            WireError::Truncated
        } else {
            WireError::Io(e.to_string())
        }
    })?;
    full.extend_from_slice(&rest);
    let n = full.len();
    let frame = open_frame_v2_expected_dir(&full, key, expected_dir)?;
    Ok((frame, n))
}

pub fn read_frame_v2<R: Read>(r: &mut R, key: &SessionKey) -> Result<(Frame, usize), WireError> {
    read_frame_v2_expected_dir(r, key, None)
}

/// Checks epoch/rank/seq fencing for authenticated v2 frames identically to v1.
pub fn fence_frame_v2(
    accounting: &mut LinkAccounting,
    frame: &Frame,
    min_epoch: u64,
    world_size: u32,
) -> Result<(), WireError> {
    accounting.fence_frame(frame, min_epoch, world_size)
}
