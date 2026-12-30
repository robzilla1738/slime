//! Pure safe-Rust FIPS 180-4 SHA-512 and RFC 8032 Ed25519 signatures (`#![forbid(unsafe_code)]`).

use std::fmt::Write as _;

const SHA512_K: [u64; 80] = [
    0x428a2f98d728ae22, 0x7137449123ef65cd, 0xb5c0fbcfec4d3b2f, 0xe9b5dba58189dbbc,
    0x3956c25bf348b538, 0x59f111f1b605d019, 0x923f82a4af194f9b, 0xab1c5ed5da6d8118,
    0xd807aa98a3030242, 0x12835b0145706fbe, 0x243185be4ee4b28c, 0x550c7dc3d5ffb4e2,
    0x72be5d74f27b896f, 0x80deb1fe3b1696b1, 0x9bdc06a725c71235, 0xc19bf174cf692694,
    0xe49b69c19ef14ad2, 0xefbe4786384f25e3, 0x0fc19dc68b8cd5b5, 0x240ca1cc77ac9c65,
    0x2de92c6f592b0275, 0x4a7484aa6ea6e483, 0x5cb0a9dcbd41fbd4, 0x76f988da831153b5,
    0x983e5152ee66dfab, 0xa831c66d2db43210, 0xb00327c898fb213f, 0xbf597fc7beef0ee4,
    0xc6e00bf33da88fc2, 0xd5a79147930aa725, 0x06ca6351e003826f, 0x142929670a0e6e70,
    0x27b70a8546d22ffc, 0x2e1b21385c26c926, 0x4d2c6dfc5ac42aed, 0x53380d139d95b3df,
    0x650a73548baf63de, 0x766a0abb3c77b2a8, 0x81c2c92e47edaee6, 0x92722c851482353b,
    0xa2bfe8a14cf10364, 0xa81a664bbc423001, 0xc24b8b70d0f89791, 0xc76c51a30654be30,
    0xd192e819d6ef5218, 0xd69906245565a910, 0xf40e35855771202a, 0x106aa07032bbd1b8,
    0x19a4c116b8d2d0c8, 0x1e376c085141ab53, 0x2748774cdf8eeb99, 0x34b0bcb5e19b48a8,
    0x391c0cb3c5c95a63, 0x4ed8aa4ae3418acb, 0x5b9cca4f7763e373, 0x682e6ff3d6b2b8a3,
    0x748f82ee5defb2fc, 0x78a5636f43172f60, 0x84c87814a1f0ab72, 0x8cc702081a6439ec,
    0x90befffa23631e28, 0xa4506cebde82bde9, 0xbef9a3f7b2c67915, 0xc67178f2e372532b,
    0xca273eceea26619c, 0xd186b8c721c0c207, 0xeada7dd6cde0eb1e, 0xf57d4f7fee6ed178,
    0x06f067aa72176fba, 0x0a637dc5a2c898a6, 0x113f9804bef90dae, 0x1b710b35131c471b,
    0x28db77f523047d84, 0x32caab7b40c72493, 0x3c9ebe0a15c9bebc, 0x431d67c49c100d4c,
    0x4cc5d4becb3e42b6, 0x597f299cfc657e2a, 0x5fcb6fab3ad6faec, 0x6c44198c4a475817,
];

/// Computes the FIPS 180-4 SHA-512 digest of `data`.
pub fn sha512(data: &[u8]) -> [u8; 64] {
    let mut h: [u64; 8] = [
        0x6a09e667f3bcc908, 0xbb67ae8584caa73b, 0x3c6ef372fe94f82b, 0xa54ff53a5f1d36f1,
        0x510e527fade682d1, 0x9b05688c2b3e6c1f, 0x1f83d9abfb41bd6b, 0x5be0cd19137e2179,
    ];
    let bit_len = (data.len() as u128) * 8;
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 128) != 112 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(128) {
        let mut w = [0u64; 80];
        for (i, slot) in w.iter_mut().take(16).enumerate() {
            let b = i * 8;
            *slot = u64::from_be_bytes(chunk[b..b + 8].try_into().expect("8-byte chunk"));
        }
        for i in 16..80 {
            let s0 = w[i - 15].rotate_right(1) ^ w[i - 15].rotate_right(8) ^ (w[i - 15] >> 7);
            let s1 = w[i - 2].rotate_right(19) ^ w[i - 2].rotate_right(61) ^ (w[i - 2] >> 6);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..80 {
            let s1 = e.rotate_right(14) ^ e.rotate_right(18) ^ e.rotate_right(41);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA512_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(28) ^ a.rotate_right(34) ^ a.rotate_right(39);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = [0u8; 64];
    for (i, word) in h.iter().enumerate() {
        out[i * 8..i * 8 + 8].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// Encodes `bytes` as lowercase hexadecimal.
pub fn encode_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

/// Decodes an exact-length hexadecimal string into `[u8; N]`.
pub fn decode_hex_exact<const N: usize>(hex: &str) -> Result<[u8; N], String> {
    if hex.len() != N * 2 {
        return Err(format!("expected {} hex chars, got {}", N * 2, hex.len()));
    }
    let mut out = [0u8; N];
    let bytes = hex.as_bytes();
    for (i, slot) in out.iter_mut().enumerate() {
        let hi = hex_nibble(bytes[i * 2])?;
        let lo = hex_nibble(bytes[i * 2 + 1])?;
        *slot = (hi << 4) | lo;
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> Result<u8, String> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(format!("invalid hex byte `0x{b:02x}`")),
    }
}

/// Canonical domain-separated message signed for a Slime package release.
pub fn package_signature_message(name: &str, version: &str, sha256_hex: &str) -> Vec<u8> {
    format!("slime-pkg-sig-v1\n{name}\n{version}\n{sha256_hex}").into_bytes()
}

/// Verifies a hex-encoded Ed25519 signature over a Slime package release digest.
pub fn verify_package_signature(
    pubkey_hex: &str,
    name: &str,
    version: &str,
    sha256_hex: &str,
    sig_hex: &str,
) -> Result<(), String> {
    if name.chars().any(char::is_control)
        || version.chars().any(char::is_control)
        || sha256_hex.chars().any(char::is_control)
    {
        return Err(format!(
            "invalid control character in package signature metadata for `{name}@{version}`"
        ));
    }
    let pk = decode_hex_exact::<32>(pubkey_hex)
        .map_err(|e| format!("invalid Ed25519 public key for `{name}@{version}`: {e}"))?;
    let sig = decode_hex_exact::<64>(sig_hex)
        .map_err(|e| format!("invalid Ed25519 signature for `{name}@{version}`: {e}"))?;
    let msg = package_signature_message(name, version, sha256_hex);
    if ed25519_verify(&pk, &msg, &sig) {
        Ok(())
    } else {
        Err(format!(
            "Ed25519 signature verification failed for `{name}@{version}` (digest `{sha256_hex}`)"
        ))
    }
}

/// RFC 8032 Ed25519 signing keypair derived from a 32-byte secret seed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ed25519Keypair {
    seed: [u8; 32],
    public: [u8; 32],
}

impl Ed25519Keypair {
    /// Derives an Ed25519 keypair from a 32-byte secret seed.
    pub fn from_seed(seed: [u8; 32]) -> Self {
        let mut h = sha512(&seed);
        clamp_scalar(&mut h[..32]);
        let mut s = [0u8; 32];
        s.copy_from_slice(&h[..32]);
        let p = scalarbase(&s);
        let public = pack_point(&p);
        Self { seed, public }
    }

    /// Returns the 32-byte compressed Ed25519 public key.
    pub fn public_key(&self) -> [u8; 32] {
        self.public
    }

    /// Returns the lowercase hex-encoded public key.
    pub fn public_key_hex(&self) -> String {
        encode_hex(&self.public)
    }

    /// Signs `msg` using deterministic RFC 8032 Ed25519.
    pub fn sign(&self, msg: &[u8]) -> [u8; 64] {
        let mut h = sha512(&self.seed);
        clamp_scalar(&mut h[..32]);

        let mut r_in = Vec::with_capacity(32 + msg.len());
        r_in.extend_from_slice(&h[32..64]);
        r_in.extend_from_slice(msg);
        let mut r = sha512(&r_in);
        reduce_scalar(&mut r);

        let r_pt = scalarbase(&r[..32]);
        let r_enc = pack_point(&r_pt);

        let mut k_in = Vec::with_capacity(64 + msg.len());
        k_in.extend_from_slice(&r_enc);
        k_in.extend_from_slice(&self.public);
        k_in.extend_from_slice(msg);
        let mut k = sha512(&k_in);
        reduce_scalar(&mut k);

        let mut x = [0i64; 64];
        for i in 0..32 {
            x[i] = i64::from(r[i]);
        }
        for i in 0..32 {
            for j in 0..32 {
                x[i + j] += i64::from(k[i]) * i64::from(h[j]);
            }
        }
        let s = mod_l(&mut x);

        let mut sig = [0u8; 64];
        sig[..32].copy_from_slice(&r_enc);
        sig[32..].copy_from_slice(&s);
        sig
    }

    /// Signs a Slime package release manifest/source digest and returns lowercase hex signature.
    pub fn sign_package(&self, name: &str, version: &str, sha256_hex: &str) -> String {
        let msg = package_signature_message(name, version, sha256_hex);
        encode_hex(&self.sign(&msg))
    }
}

/// Strictly verifies an RFC 8032 Ed25519 signature (`S < L`, canonical encodings, on-curve points).
pub fn ed25519_verify(public_key: &[u8; 32], msg: &[u8], signature: &[u8; 64]) -> bool {
    let r_bytes: &[u8; 32] = signature[..32].try_into().expect("32 bytes");
    let s_bytes: &[u8; 32] = signature[32..].try_into().expect("32 bytes");
    if !is_canonical_scalar(s_bytes) || !is_canonical_field(public_key) || !is_canonical_field(r_bytes) {
        return false;
    }
    let Some(neg_a) = unpack_neg(public_key) else {
        return false;
    };
    // Reject identity and small-order public keys ([8]A == O) to block degenerate forgeries.
    let a2 = point_add(&neg_a, &neg_a);
    let a4 = point_add(&a2, &a2);
    let a8 = point_add(&a4, &a4);
    let mut identity = [0u8; 32];
    identity[0] = 1;
    if pack_point(&a8) == identity {
        return false;
    }
    if unpack_neg(r_bytes).is_none() {
        return false;
    }

    let mut k_in = Vec::with_capacity(64 + msg.len());
    k_in.extend_from_slice(r_bytes);
    k_in.extend_from_slice(public_key);
    k_in.extend_from_slice(msg);
    let mut k = sha512(&k_in);
    reduce_scalar(&mut k);

    let p1 = scalarmult(&neg_a, &k[..32]);
    let p2 = scalarbase(s_bytes);
    let sum = point_add(&p1, &p2);
    let enc = pack_point(&sum);
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= enc[i] ^ r_bytes[i];
    }
    diff == 0
}

// Field arithmetic mod p = 2^255 - 19 using 16 signed 16-bit limbs (TweetNaCl layout).
type Gf = [i64; 16];
type Point = [Gf; 4]; // Extended twisted Edwards coordinates (X, Y, Z, T).

const GF0: Gf = [0; 16];
const GF1: Gf = [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
const D: Gf = [
    0x78a3, 0x1359, 0x4dca, 0x75eb, 0xd8ab, 0x4141, 0x0a4d, 0x0070,
    0xe898, 0x7779, 0x4079, 0x8cc7, 0xfe73, 0x2b6f, 0x6cee, 0x5203,
];
const D2: Gf = [
    0xf159, 0x26b2, 0x9b94, 0xebd6, 0xb156, 0x8283, 0x149a, 0x00e0,
    0xd130, 0xeef3, 0x80f2, 0x198e, 0xfce7, 0x56df, 0xd9dc, 0x2406,
];
const BX: Gf = [
    0xd51a, 0x8f25, 0x2d60, 0xc956, 0xa7b2, 0x9525, 0xc760, 0x692c,
    0xdc5c, 0xfdd6, 0xe231, 0xc0a4, 0x53fe, 0xcd6e, 0x36d3, 0x2169,
];
const BY: Gf = [
    0x6658, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666,
    0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666,
];
const SQRT_M1: Gf = [
    0xa0b0, 0x4a0e, 0x1b27, 0xc4ee, 0xe478, 0xad2f, 0x1806, 0x2f43,
    0xd7a7, 0x3dfb, 0x0099, 0x2b4d, 0xdf0b, 0x4fc1, 0x2480, 0x2b83,
];

// Ed25519 prime group order L (little-endian bytes).
const L: [u64; 32] = [
    0xed, 0xd3, 0xf5, 0x5c, 0x1a, 0x63, 0x12, 0x58,
    0xd6, 0x9c, 0xf7, 0xa2, 0xde, 0xf9, 0xde, 0x14,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10,
];

// Prime field modulus p = 2^255 - 19 (little-endian bytes).
const P_BYTES: [u8; 32] = [
    0xed, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f,
];

fn clamp_scalar(s: &mut [u8]) {
    s[0] &= 248;
    s[31] &= 127;
    s[31] |= 64;
}

fn is_canonical_scalar(s: &[u8; 32]) -> bool {
    for i in (0..32).rev() {
        let l = L[i] as u8;
        if s[i] < l {
            return true;
        }
        if s[i] > l {
            return false;
        }
    }
    false
}

fn is_canonical_field(y: &[u8; 32]) -> bool {
    for i in (0..32).rev() {
        let b = if i == 31 { y[i] & 0x7f } else { y[i] };
        if b < P_BYTES[i] {
            return true;
        }
        if b > P_BYTES[i] {
            return false;
        }
    }
    false
}

fn car25519(o: &mut Gf) {
    for i in 0..16 {
        o[i] += 1 << 16;
        let c = o[i] >> 16;
        o[i] -= c << 16;
        if i < 15 {
            o[i + 1] += c - 1;
        } else {
            o[0] += 38 * (c - 1);
        }
    }
}

fn sel25519(p: &mut Gf, q: &mut Gf, b: i64) {
    let c = !(b - 1);
    for i in 0..16 {
        let t = c & (p[i] ^ q[i]);
        p[i] ^= t;
        q[i] ^= t;
    }
}

fn cswap(p: &mut Point, q: &mut Point, b: i64) {
    for i in 0..4 {
        sel25519(&mut p[i], &mut q[i], b);
    }
}

fn gf_add(a: &Gf, b: &Gf) -> Gf {
    let mut o = GF0;
    for i in 0..16 {
        o[i] = a[i] + b[i];
    }
    o
}

fn gf_sub(a: &Gf, b: &Gf) -> Gf {
    let mut o = GF0;
    for i in 0..16 {
        o[i] = a[i] - b[i];
    }
    o
}

fn gf_mul(a: &Gf, b: &Gf) -> Gf {
    let mut t = [0i64; 31];
    for i in 0..16 {
        for j in 0..16 {
            t[i + j] += a[i] * b[j];
        }
    }
    for i in 0..15 {
        t[i] += 38 * t[i + 16];
    }
    let mut o = GF0;
    o.copy_from_slice(&t[..16]);
    car25519(&mut o);
    car25519(&mut o);
    o
}

fn gf_sq(a: &Gf) -> Gf {
    gf_mul(a, a)
}

fn gf_inv(a: &Gf) -> Gf {
    let mut c = *a;
    for i in (0..=253).rev() {
        c = gf_sq(&c);
        if i != 2 && i != 4 {
            c = gf_mul(&c, a);
        }
    }
    c
}

fn gf_pow2523(a: &Gf) -> Gf {
    let mut c = *a;
    for i in (0..=250).rev() {
        c = gf_sq(&c);
        if i != 1 {
            c = gf_mul(&c, a);
        }
    }
    c
}

fn pack25519(n: &Gf) -> [u8; 32] {
    let mut t = *n;
    car25519(&mut t);
    car25519(&mut t);
    car25519(&mut t);
    let mut m = GF0;
    for _ in 0..2 {
        m[0] = t[0] - 0xffed;
        for i in 1..15 {
            m[i] = t[i] - 0xffff - ((m[i - 1] >> 16) & 1);
            m[i - 1] &= 0xffff;
        }
        m[15] = t[15] - 0x7fff - ((m[14] >> 16) & 1);
        let b = (m[15] >> 16) & 1;
        m[14] &= 0xffff;
        sel25519(&mut t, &mut m, 1 - b);
    }
    let mut o = [0u8; 32];
    for i in 0..16 {
        o[2 * i] = (t[i] & 0xff) as u8;
        o[2 * i + 1] = ((t[i] >> 8) & 0xff) as u8;
    }
    o
}

fn unpack25519(n: &[u8; 32]) -> Gf {
    let mut o = GF0;
    for i in 0..16 {
        o[i] = i64::from(n[2 * i]) + (i64::from(n[2 * i + 1]) << 8);
    }
    o[15] &= 0x7fff;
    o
}

fn gf_neq(a: &Gf, b: &Gf) -> bool {
    pack25519(a) != pack25519(b)
}

fn gf_par(a: &Gf) -> u8 {
    pack25519(a)[0] & 1
}

fn pack_point(p: &Point) -> [u8; 32] {
    let zi = gf_inv(&p[2]);
    let tx = gf_mul(&p[0], &zi);
    let ty = gf_mul(&p[1], &zi);
    let mut out = pack25519(&ty);
    out[31] ^= gf_par(&tx) << 7;
    out
}

fn unpack_neg(p: &[u8; 32]) -> Option<Point> {
    let y = unpack25519(p);
    let num = gf_sub(&gf_sq(&y), &GF1);
    let den = gf_add(&gf_mul(&gf_sq(&y), &D), &GF1);
    let den2 = gf_sq(&den);
    let den4 = gf_sq(&den2);
    let t = gf_mul(&gf_mul(&num, &den4), &den2); // num * den^6; multiplied by den below -> num * den^7.
    let mut x = gf_mul(&gf_pow2523(&gf_mul(&t, &den)), &gf_mul(&num, &gf_mul(&den2, &den)));

    let chk = gf_mul(&gf_sq(&x), &den);
    if gf_neq(&chk, &num) {
        x = gf_mul(&x, &SQRT_M1);
    }
    let chk2 = gf_mul(&gf_sq(&x), &den);
    if gf_neq(&chk2, &num) {
        return None;
    }
    let sign = p[31] >> 7;
    if pack25519(&x) == [0u8; 32] && sign == 1 {
        return None;
    }
    if gf_par(&x) == sign {
        x = gf_sub(&GF0, &x);
    }
    let t_coord = gf_mul(&x, &y);
    Some([x, y, GF1, t_coord])
}

fn point_add(p: &Point, q: &Point) -> Point {
    let a = gf_mul(&gf_sub(&p[1], &p[0]), &gf_sub(&q[1], &q[0]));
    let b = gf_mul(&gf_add(&p[1], &p[0]), &gf_add(&q[1], &q[0]));
    let c = gf_mul(&gf_mul(&p[3], &q[3]), &D2);
    let d = gf_mul(&gf_add(&p[2], &p[2]), &q[2]);
    let e = gf_sub(&b, &a);
    let f = gf_sub(&d, &c);
    let g = gf_add(&d, &c);
    let h = gf_add(&b, &a);
    [gf_mul(&e, &f), gf_mul(&h, &g), gf_mul(&g, &f), gf_mul(&e, &h)]
}

fn scalarmult(q: &Point, s: &[u8]) -> Point {
    let mut p = [GF0, GF1, GF1, GF0];
    let mut q = *q;
    for i in (0..=255).rev() {
        let b = i64::from((s[i >> 3] >> (i & 7)) & 1);
        cswap(&mut p, &mut q, b);
        q = point_add(&q, &p);
        p = point_add(&p, &p);
        cswap(&mut p, &mut q, b);
    }
    p
}

fn scalarbase(s: &[u8]) -> Point {
    let t = gf_mul(&BX, &BY);
    scalarmult(&[BX, BY, GF1, t], s)
}

fn mod_l(x: &mut [i64; 64]) -> [u8; 32] {
    for i in (32..64).rev() {
        let mut carry = 0i64;
        for j in (i - 32)..(i - 12) {
            x[j] += carry - 16 * x[i] * (L[j - (i - 32)] as i64);
            carry = (x[j] + 128) >> 8;
            x[j] -= carry << 8;
        }
        x[i - 12] += carry;
        x[i] = 0;
    }
    let mut carry = 0i64;
    for j in 0..32 {
        x[j] += carry - (x[31] >> 4) * (L[j] as i64);
        carry = x[j] >> 8;
        x[j] &= 255;
    }
    for j in 0..32 {
        x[j] -= carry * (L[j] as i64);
    }
    let mut out = [0u8; 32];
    for i in 0..32 {
        x[i + 1] += x[i] >> 8;
        out[i] = (x[i] & 255) as u8;
    }
    out
}

fn reduce_scalar(r: &mut [u8; 64]) {
    let mut x = [0i64; 64];
    for i in 0..64 {
        x[i] = i64::from(r[i]);
    }
    let reduced = mod_l(&mut x);
    r.fill(0);
    r[..32].copy_from_slice(&reduced);
}
