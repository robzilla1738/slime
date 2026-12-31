//! Pure safe Rust RFC/FIPS cryptographic primitives and Base64 codecs for recording privacy.
//!
//! Primitives match `std/crypto/src/lib.slime` (`D05`) and reuse `crate::identity::sha256`
//! and `crate::secret::Secret` without adding external dependencies or `unsafe` code:
//! - FIPS 180-4 SHA-256 (reused from `crate::identity::sha256`)
//! - RFC 2104 HMAC-SHA256
//! - RFC 5869 HKDF-SHA256
//! - RFC 8439 ChaCha20, Poly1305, and ChaCha20-Poly1305 AEAD
//! - RFC 4648 Base64 and Base64url

use std::fmt;
use std::hint::black_box;

use crate::identity::sha256;
use crate::mini_json::hex_encode;
use crate::secret::{Secret, Zeroize};

use super::PrivacyError;

const MAX_HKDF_BYTES: usize = 255 * 32;

/// Overwrites `buf` with zero bytes while hindering dead-store elimination.
pub fn zeroize_bytes(buf: &mut [u8]) {
    buf.fill(0);
    black_box(buf.as_mut_ptr());
}

/// Constant-time equality comparison without early exit on differing bytes.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    black_box(diff) == 0
}

/// 32-byte symmetric recording key protected by `Secret<[u8; 32]>` (redacted Display/Debug,
/// zeroized on drop).
#[derive(Clone)]
pub struct RecordingKey {
    raw: Secret<[u8; 32]>,
    key_id: [u8; 8],
}

impl RecordingKey {
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        let mut msg = Vec::with_capacity(24 + 32);
        msg.extend_from_slice(b"slime-privacy-key-id-v1\0");
        msg.extend_from_slice(&bytes);
        let digest = sha256(&msg);
        zeroize_bytes(&mut msg);
        let mut key_id = [0u8; 8];
        key_id.copy_from_slice(&digest[..8]);
        Self {
            raw: Secret::new(bytes),
            key_id,
        }
    }

    /// Generates a fresh 256-bit key from the operating system CSPRNG.
    pub fn from_os_rng() -> Result<Self, PrivacyError> {
        let bytes = os_random_bytes::<32>()?;
        let key = Self::from_bytes(bytes);
        let mut wiped = bytes;
        wiped.zeroize();
        Ok(key)
    }

    pub fn key_id(&self) -> [u8; 8] {
        self.key_id
    }

    pub fn key_id_hex(&self) -> String {
        hex_encode(&self.key_id)
    }

    /// Returns raw key bytes at explicit cryptographic boundaries only.
    pub(crate) fn expose_bytes(&self) -> &[u8; 32] {
        self.raw.expose()
    }

    /// Derives a domain-separated 32-byte subkey via HKDF-SHA256.
    pub fn subkey(&self, info: &[u8]) -> Result<[u8; 32], PrivacyError> {
        let mut out = [0u8; 32];
        hkdf_sha256(b"slime-privacy-kdf-v1", self.raw.expose(), info, &mut out)?;
        Ok(out)
    }
}

impl fmt::Debug for RecordingKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RecordingKey")
            .field("key_id", &self.key_id_hex())
            .field("raw", &"<redacted>")
            .finish()
    }
}

impl fmt::Display for RecordingKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RecordingKey({})", self.key_id_hex())
    }
}

/// Reads `N` random bytes from the OS CSPRNG without `unsafe`.
#[cfg(unix)]
pub fn os_random_bytes<const N: usize>() -> Result<[u8; N], PrivacyError> {
    use std::io::Read;
    let mut file = std::fs::File::open("/dev/urandom")
        .map_err(|e| PrivacyError::RngUnavailable(format!("/dev/urandom: {e}")))?;
    let mut out = [0u8; N];
    file.read_exact(&mut out)
        .map_err(|e| PrivacyError::RngUnavailable(format!("read /dev/urandom: {e}")))?;
    Ok(out)
}

#[cfg(not(unix))]
pub fn os_random_bytes<const N: usize>() -> Result<[u8; N], PrivacyError> {
    Err(PrivacyError::RngUnavailable(
        "OS CSPRNG source not configured for this platform".to_owned(),
    ))
}

/// Monotone 96-bit AEAD nonce generator (32-bit domain prefix || 64-bit big-endian counter).
/// Intentionally not `Clone`/`Copy` so moving a generator cannot duplicate a nonce.
pub struct NonceGen {
    prefix: u32,
    counter: u64,
    exhausted: bool,
}

impl NonceGen {
    pub fn new(prefix: u32) -> Self {
        Self {
            prefix,
            counter: 0,
            exhausted: false,
        }
    }

    pub fn next_nonce(&mut self) -> Result<[u8; 12], PrivacyError> {
        if self.exhausted {
            return Err(PrivacyError::NonceExhausted);
        }
        let mut out = [0u8; 12];
        out[..4].copy_from_slice(&self.prefix.to_be_bytes());
        out[4..12].copy_from_slice(&self.counter.to_be_bytes());
        if self.counter == u64::MAX {
            self.exhausted = true;
        } else {
            self.counter += 1;
        }
        Ok(out)
    }
}

/// RFC 2104 HMAC-SHA256.
pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut block = [0u8; 64];
    if key.len() > 64 {
        let kh = sha256(key);
        block[..32].copy_from_slice(&kh);
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0u8; 64];
    let mut opad = [0u8; 64];
    for i in 0..64 {
        ipad[i] = block[i] ^ 0x36;
        opad[i] = block[i] ^ 0x5c;
    }
    let mut inner = Vec::with_capacity(64 + msg.len());
    inner.extend_from_slice(&ipad);
    inner.extend_from_slice(msg);
    let inner_hash = sha256(&inner);
    zeroize_bytes(&mut inner);

    let mut outer = [0u8; 96];
    outer[..64].copy_from_slice(&opad);
    outer[64..96].copy_from_slice(&inner_hash);
    let out = sha256(&outer);
    zeroize_bytes(&mut block);
    zeroize_bytes(&mut ipad);
    zeroize_bytes(&mut opad);
    zeroize_bytes(&mut outer);
    out
}

/// RFC 5869 HKDF-SHA256 extract + expand.
pub fn hkdf_sha256(
    salt: &[u8],
    ikm: &[u8],
    info: &[u8],
    out: &mut [u8],
) -> Result<(), PrivacyError> {
    if out.len() > MAX_HKDF_BYTES {
        return Err(PrivacyError::InvalidLength(format!(
            "HKDF output length {} exceeds {MAX_HKDF_BYTES}",
            out.len()
        )));
    }
    if out.is_empty() {
        return Ok(());
    }
    let zero_salt = [0u8; 32];
    let effective_salt = if salt.is_empty() { &zero_salt } else { salt };
    let mut prk = hmac_sha256(effective_salt, ikm);
    let mut prev = [0u8; 32];
    let mut has_prev = false;
    let mut written = 0usize;
    let mut counter = 1u8;
    let mut buf = Vec::with_capacity(32 + info.len() + 1);
    while written < out.len() {
        buf.clear();
        if has_prev {
            buf.extend_from_slice(&prev);
        }
        buf.extend_from_slice(info);
        buf.push(counter);
        prev = hmac_sha256(&prk, &buf);
        has_prev = true;
        let take = (out.len() - written).min(32);
        out[written..written + take].copy_from_slice(&prev[..take]);
        written += take;
        counter = counter.wrapping_add(1);
    }
    zeroize_bytes(&mut prk);
    zeroize_bytes(&mut prev);
    zeroize_bytes(&mut buf);
    Ok(())
}

#[inline]
fn quarter_round(state: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    state[a] = state[a].wrapping_add(state[b]);
    state[d] = (state[d] ^ state[a]).rotate_left(16);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] = (state[b] ^ state[c]).rotate_left(12);
    state[a] = state[a].wrapping_add(state[b]);
    state[d] = (state[d] ^ state[a]).rotate_left(8);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] = (state[b] ^ state[c]).rotate_left(7);
}

fn read_le_u32(src: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([src[off], src[off + 1], src[off + 2], src[off + 3]])
}

fn chacha20_block(key: &[u8; 32], counter: u32, nonce: &[u8; 12]) -> [u8; 64] {
    let init: [u32; 16] = [
        0x6170_7865,
        0x3320_646e,
        0x7962_2d32,
        0x6b20_6574,
        read_le_u32(key, 0),
        read_le_u32(key, 4),
        read_le_u32(key, 8),
        read_le_u32(key, 12),
        read_le_u32(key, 16),
        read_le_u32(key, 20),
        read_le_u32(key, 24),
        read_le_u32(key, 28),
        counter,
        read_le_u32(nonce, 0),
        read_le_u32(nonce, 4),
        read_le_u32(nonce, 8),
    ];
    let mut working = init;
    for _ in 0..10 {
        quarter_round(&mut working, 0, 4, 8, 12);
        quarter_round(&mut working, 1, 5, 9, 13);
        quarter_round(&mut working, 2, 6, 10, 14);
        quarter_round(&mut working, 3, 7, 11, 15);
        quarter_round(&mut working, 0, 5, 10, 15);
        quarter_round(&mut working, 1, 6, 11, 12);
        quarter_round(&mut working, 2, 7, 8, 13);
        quarter_round(&mut working, 3, 4, 9, 14);
    }
    let mut out = [0u8; 64];
    for i in 0..16 {
        let word = working[i].wrapping_add(init[i]);
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    out
}

/// RFC 8439 ChaCha20 XOR stream cipher.
pub fn chacha20_xor(key: &[u8; 32], mut counter: u32, nonce: &[u8; 12], data: &mut [u8]) {
    let mut offset = 0usize;
    while offset < data.len() {
        let mut block = chacha20_block(key, counter, nonce);
        let take = (data.len() - offset).min(64);
        for i in 0..take {
            data[offset + i] ^= block[i];
        }
        zeroize_bytes(&mut block);
        counter = counter.wrapping_add(1);
        offset += take;
    }
}

/// RFC 8439 Poly1305 one-time authenticator using exact 5-limb radix-$2^{26}$ arithmetic.
pub fn poly1305_tag(key: &[u8; 32], msg: &[u8]) -> [u8; 16] {
    // Clamp r per RFC 8439 section 2.5.
    let mut r_bytes = [0u8; 16];
    r_bytes.copy_from_slice(&key[..16]);
    r_bytes[3] &= 15;
    r_bytes[7] &= 15;
    r_bytes[11] &= 15;
    r_bytes[15] &= 15;
    r_bytes[4] &= 252;
    r_bytes[8] &= 252;
    r_bytes[12] &= 252;

    let t0 = u64::from(read_le_u32(&r_bytes, 0));
    let t1 = u64::from(read_le_u32(&r_bytes, 4));
    let t2 = u64::from(read_le_u32(&r_bytes, 8));
    let t3 = u64::from(read_le_u32(&r_bytes, 12));

    let r0 = u128::from(t0 & 0x03ff_ffff);
    let r1 = u128::from(((t0 >> 26) | (t1 << 6)) & 0x03ff_ffff);
    let r2 = u128::from(((t1 >> 20) | (t2 << 12)) & 0x03ff_ffff);
    let r3 = u128::from(((t2 >> 14) | (t3 << 18)) & 0x03ff_ffff);
    let r4 = u128::from((t3 >> 8) & 0x03ff_ffff);

    let s1 = r1 * 5;
    let s2 = r2 * 5;
    let s3 = r3 * 5;
    let s4 = r4 * 5;

    let (mut h0, mut h1, mut h2, mut h3, mut h4) = (0u128, 0u128, 0u128, 0u128, 0u128);
    let mut pos = 0usize;
    while pos < msg.len() {
        let mut blk = [0u8; 17];
        let take = (msg.len() - pos).min(16);
        blk[..take].copy_from_slice(&msg[pos..pos + take]);
        blk[take] = 1;
        pos += take;

        let b0 = u128::from(read_le_u32(&blk, 0));
        let b1 = u128::from(read_le_u32(&blk, 4));
        let b2 = u128::from(read_le_u32(&blk, 8));
        let b3 = u128::from(read_le_u32(&blk, 12));
        let b4 = u128::from(blk[16]);

        h0 += b0 & 0x03ff_ffff;
        h1 += ((b0 >> 26) | (b1 << 6)) & 0x03ff_ffff;
        h2 += ((b1 >> 20) | (b2 << 12)) & 0x03ff_ffff;
        h3 += ((b2 >> 14) | (b3 << 18)) & 0x03ff_ffff;
        h4 += (b3 >> 8) | (b4 << 24);

        let d0 = h0 * r0 + h1 * s4 + h2 * s3 + h3 * s2 + h4 * s1;
        let mut d1 = h0 * r1 + h1 * r0 + h2 * s4 + h3 * s3 + h4 * s2;
        let mut d2 = h0 * r2 + h1 * r1 + h2 * r0 + h3 * s4 + h4 * s3;
        let mut d3 = h0 * r3 + h1 * r2 + h2 * r1 + h3 * r0 + h4 * s4;
        let mut d4 = h0 * r4 + h1 * r3 + h2 * r2 + h3 * r1 + h4 * r0;

        let mut c = d0 >> 26;
        h0 = d0 & 0x03ff_ffff;
        d1 += c;
        c = d1 >> 26;
        h1 = d1 & 0x03ff_ffff;
        d2 += c;
        c = d2 >> 26;
        h2 = d2 & 0x03ff_ffff;
        d3 += c;
        c = d3 >> 26;
        h3 = d3 & 0x03ff_ffff;
        d4 += c;
        c = d4 >> 26;
        h4 = d4 & 0x03ff_ffff;
        h0 += c * 5;
        c = h0 >> 26;
        h0 &= 0x03ff_ffff;
        h1 += c;
    }

    // Full carry propagation and constant-time reduction mod 2^130 - 5.
    let mut c = h1 >> 26;
    h1 &= 0x03ff_ffff;
    h2 += c;
    c = h2 >> 26;
    h2 &= 0x03ff_ffff;
    h3 += c;
    c = h3 >> 26;
    h3 &= 0x03ff_ffff;
    h4 += c;
    c = h4 >> 26;
    h4 &= 0x03ff_ffff;
    h0 += c * 5;
    c = h0 >> 26;
    h0 &= 0x03ff_ffff;
    h1 += c;

    let mut g0 = h0 + 5;
    c = g0 >> 26;
    g0 &= 0x03ff_ffff;
    let mut g1 = h1 + c;
    c = g1 >> 26;
    g1 &= 0x03ff_ffff;
    let mut g2 = h2 + c;
    c = g2 >> 26;
    g2 &= 0x03ff_ffff;
    let mut g3 = h3 + c;
    c = g3 >> 26;
    g3 &= 0x03ff_ffff;
    let g4 = (h4 + c).wrapping_sub(1u128 << 26);

    // If g4 borrowed (top bit set), select h; otherwise select g.
    let mask = (g4 >> 127).wrapping_sub(1); // 0 when borrow occurred, u128::MAX when h >= p
    let inv = !mask;
    h0 = (h0 & inv) | (g0 & mask);
    h1 = (h1 & inv) | (g1 & mask);
    h2 = (h2 & inv) | (g2 & mask);
    h3 = (h3 & inv) | (g3 & mask);
    h4 = (h4 & inv) | (g4 & mask);

    // Convert 26-bit limbs back to 128-bit integer mod 2^128 and add pad s.
    let f0 = (h0 | (h1 << 26)) & 0xffff_ffff;
    let f1 = ((h1 >> 6) | (h2 << 20)) & 0xffff_ffff;
    let f2 = ((h2 >> 12) | (h3 << 14)) & 0xffff_ffff;
    let f3 = ((h3 >> 18) | (h4 << 8)) & 0xffff_ffff;

    let mut sum = f0 + u128::from(read_le_u32(key, 16));
    let w0 = sum as u32;
    sum = (sum >> 32) + f1 + u128::from(read_le_u32(key, 20));
    let w1 = sum as u32;
    sum = (sum >> 32) + f2 + u128::from(read_le_u32(key, 24));
    let w2 = sum as u32;
    sum = (sum >> 32) + f3 + u128::from(read_le_u32(key, 28));
    let w3 = sum as u32;

    let mut tag = [0u8; 16];
    tag[0..4].copy_from_slice(&w0.to_le_bytes());
    tag[4..8].copy_from_slice(&w1.to_le_bytes());
    tag[8..12].copy_from_slice(&w2.to_le_bytes());
    tag[12..16].copy_from_slice(&w3.to_le_bytes());
    zeroize_bytes(&mut r_bytes);
    tag
}

fn poly1305_aead_input(aad: &[u8], ciphertext: &[u8]) -> Vec<u8> {
    let aad_pad = (16 - (aad.len() % 16)) % 16;
    let ct_pad = (16 - (ciphertext.len() % 16)) % 16;
    let mut mac_data = Vec::with_capacity(aad.len() + aad_pad + ciphertext.len() + ct_pad + 16);
    mac_data.extend_from_slice(aad);
    mac_data.resize(mac_data.len() + aad_pad, 0);
    mac_data.extend_from_slice(ciphertext);
    mac_data.resize(mac_data.len() + ct_pad, 0);
    mac_data.extend_from_slice(&(aad.len() as u64).to_le_bytes());
    mac_data.extend_from_slice(&(ciphertext.len() as u64).to_le_bytes());
    mac_data
}

fn poly1305_key_gen(key: &[u8; 32], nonce: &[u8; 12]) -> [u8; 32] {
    let mut blk = chacha20_block(key, 0, nonce);
    let mut otk = [0u8; 32];
    otk.copy_from_slice(&blk[..32]);
    zeroize_bytes(&mut blk);
    otk
}

/// RFC 8439 ChaCha20-Poly1305 authenticated encryption.
pub fn aead_seal(
    key: &[u8; 32],
    nonce: &[u8; 12],
    aad: &[u8],
    plaintext: &[u8],
) -> (Vec<u8>, [u8; 16]) {
    let mut otk = poly1305_key_gen(key, nonce);
    let mut ct = plaintext.to_vec();
    chacha20_xor(key, 1, nonce, &mut ct);
    let mac_data = poly1305_aead_input(aad, &ct);
    let tag = poly1305_tag(&otk, &mac_data);
    zeroize_bytes(&mut otk);
    (ct, tag)
}

/// RFC 8439 ChaCha20-Poly1305 authenticated decryption (verifies tag before decrypting).
pub fn aead_open(
    key: &[u8; 32],
    nonce: &[u8; 12],
    aad: &[u8],
    ciphertext: &[u8],
    tag: &[u8; 16],
) -> Result<Vec<u8>, PrivacyError> {
    let mut otk = poly1305_key_gen(key, nonce);
    let mac_data = poly1305_aead_input(aad, ciphertext);
    let expected = poly1305_tag(&otk, &mac_data);
    zeroize_bytes(&mut otk);
    if !ct_eq(&expected, tag) {
        return Err(PrivacyError::Tampered);
    }
    let mut pt = ciphertext.to_vec();
    chacha20_xor(key, 1, nonce, &mut pt);
    Ok(pt)
}

const B64_STD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const B64_URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn encode_base64_with(input: &[u8], alphabet: &[u8; 64], pad: bool) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut i = 0;
    while i < input.len() {
        let b0 = input[i];
        let has_b1 = i + 1 < input.len();
        let has_b2 = i + 2 < input.len();
        let b1 = if has_b1 { input[i + 1] } else { 0 };
        let b2 = if has_b2 { input[i + 2] } else { 0 };
        let n = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);
        out.push(alphabet[((n >> 18) & 63) as usize] as char);
        out.push(alphabet[((n >> 12) & 63) as usize] as char);
        if has_b1 {
            out.push(alphabet[((n >> 6) & 63) as usize] as char);
        } else if pad {
            out.push('=');
        }
        if has_b2 {
            out.push(alphabet[(n & 63) as usize] as char);
        } else if pad {
            out.push('=');
        }
        i += 3;
    }
    out
}

fn b64_val(b: u8, url_safe: bool) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' if !url_safe => Some(62),
        b'/' if !url_safe => Some(63),
        b'-' if url_safe => Some(62),
        b'_' if url_safe => Some(63),
        _ => None,
    }
}

fn decode_base64_with(input: &str, url_safe: bool) -> Result<Vec<u8>, PrivacyError> {
    let raw = input.as_bytes();
    let pad_count = raw.iter().rev().take_while(|&&b| b == b'=').count();
    if pad_count > 2 {
        return Err(PrivacyError::Codec("invalid base64 padding length".to_owned()));
    }
    if pad_count > 0 && !raw.len().is_multiple_of(4) {
        return Err(PrivacyError::Codec("padded base64 length must be a multiple of 4".to_owned()));
    }
    let bytes = &raw[..raw.len() - pad_count];
    if bytes.contains(&b'=') || bytes.len() % 4 == 1 {
        return Err(PrivacyError::Codec("invalid base64 padding or length".to_owned()));
    }
    let mut out = Vec::with_capacity((bytes.len() * 3) / 4);
    let mut i = 0;
    while i < bytes.len() {
        let rem = bytes.len() - i;
        let v0 = b64_val(bytes[i], url_safe)
            .ok_or_else(|| PrivacyError::Codec("invalid base64 byte".to_owned()))?;
        let v1 = b64_val(bytes[i + 1], url_safe)
            .ok_or_else(|| PrivacyError::Codec("invalid base64 byte".to_owned()))?;
        if rem == 2 && (v1 & 0x0f) != 0 {
            return Err(PrivacyError::Codec("non-zero base64 trailing pad bits".to_owned()));
        }
        out.push((v0 << 2) | (v1 >> 4));
        if rem >= 3 {
            let v2 = b64_val(bytes[i + 2], url_safe)
                .ok_or_else(|| PrivacyError::Codec("invalid base64 byte".to_owned()))?;
            if rem == 3 && (v2 & 0x03) != 0 {
                return Err(PrivacyError::Codec("non-zero base64 trailing pad bits".to_owned()));
            }
            out.push((v1 << 4) | (v2 >> 2));
            if rem >= 4 {
                let v3 = b64_val(bytes[i + 3], url_safe)
                    .ok_or_else(|| PrivacyError::Codec("invalid base64 byte".to_owned()))?;
                out.push((v2 << 6) | v3);
            }
        }
        i += 4;
    }
    Ok(out)
}

pub fn base64_encode(input: &[u8]) -> String {
    encode_base64_with(input, B64_STD, true)
}

pub fn base64_decode(input: &str) -> Result<Vec<u8>, PrivacyError> {
    decode_base64_with(input, false)
}

pub fn base64url_encode(input: &[u8], pad: bool) -> String {
    encode_base64_with(input, B64_URL, pad)
}

pub fn base64url_decode(input: &str) -> Result<Vec<u8>, PrivacyError> {
    decode_base64_with(input, true)
}
