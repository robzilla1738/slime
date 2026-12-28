//! Strict W5 JSON envelope, CSV row validation/canonicalization, and SHA-256.

use std::fmt::Write as _;

use crate::http::is_valid_req_id;

pub const MAX_ROWS: usize = 256;
pub const MAX_LINE_LEN: usize = 64;

pub struct ImportPayload {
    pub req_id: String,
    pub hash: String,
    pub rows: Vec<(String, i64)>,
}

pub fn parse_import(body: &[u8]) -> Result<ImportPayload, (u16, &'static str)> {
    let text = std::str::from_utf8(body).map_err(|_| (400, "invalid_json"))?;
    let (req_id, csv) = parse_envelope(text).map_err(|_| (400, "invalid_json"))?;
    if !is_valid_req_id(&req_id) {
        return Err((400, "invalid_req_id"));
    }
    if csv.is_empty() {
        return Err((400, "invalid_row_count"));
    }
    let trimmed = csv.strip_suffix('\n').unwrap_or(&csv);
    if trimmed.is_empty() {
        return Err((400, "invalid_row_count"));
    }

    let mut rows = Vec::with_capacity(16);
    let mut normalized = String::with_capacity(trimmed.len() + 16);
    for raw_line in trimmed.split('\n') {
        if rows.len() >= MAX_ROWS {
            return Err((400, "invalid_row_count"));
        }
        if raw_line.len() > MAX_LINE_LEN {
            return Err((400, "invalid_csv"));
        }
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let Some((id_str, cents_str)) = line.split_once(',') else {
            return Err((400, "invalid_csv"));
        };
        if cents_str.contains(',') {
            return Err((400, "invalid_csv"));
        }
        let id = parse_u64_strict(id_str).ok_or((400, "invalid_csv"))?;
        let cents = parse_i64_strict(cents_str).ok_or((400, "invalid_csv"))?;
        let id_canon = id.to_string();
        let _ = writeln!(normalized, "{},{}", id_canon, cents);
        rows.push((id_canon, cents));
    }
    let hash = sha256_hex(normalized.as_bytes());
    Ok(ImportPayload { req_id, hash, rows })
}

fn parse_u64_strict(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u64>().ok()
}

fn parse_i64_strict(s: &str) -> Option<i64> {
    let digits = s.strip_prefix('-').unwrap_or(s);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<i64>().ok()
}

fn parse_envelope(input: &str) -> Result<(String, String), ()> {
    let mut p = Parser { bytes: input.as_bytes(), pos: 0 };
    p.skip_ws();
    p.expect(b'{')?;
    p.skip_ws();

    let mut req_id: Option<String> = None;
    let mut csv: Option<String> = None;
    for idx in 0..2 {
        if idx == 1 {
            p.expect(b',')?;
            p.skip_ws();
        }
        let key = p.parse_string()?;
        p.skip_ws();
        p.expect(b':')?;
        p.skip_ws();
        let val = p.parse_string()?;
        match key.as_str() {
            "req_id" if req_id.is_none() => req_id = Some(val),
            "csv" if csv.is_none() => csv = Some(val),
            _ => return Err(()),
        }
        p.skip_ws();
    }
    p.expect(b'}')?;
    p.skip_ws();
    if p.pos != p.bytes.len() {
        return Err(());
    }
    Ok((req_id.ok_or(())?, csv.ok_or(())?))
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.pos += 1;
        Some(b)
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.pos += 1;
        }
    }

    fn expect(&mut self, expected: u8) -> Result<(), ()> {
        if self.next() == Some(expected) { Ok(()) } else { Err(()) }
    }

    fn parse_hex4(&mut self) -> Result<u16, ()> {
        let mut val = 0u16;
        for _ in 0..4 {
            let b = self.next().ok_or(())?;
            let nib = match b {
                b'0'..=b'9' => (b - b'0') as u16,
                b'a'..=b'f' => (b - b'a' + 10) as u16,
                b'A'..=b'F' => (b - b'A' + 10) as u16,
                _ => return Err(()),
            };
            val = (val << 4) | nib;
        }
        Ok(val)
    }

    fn parse_string(&mut self) -> Result<String, ()> {
        self.expect(b'"')?;
        let mut out = String::new();
        while let Some(b) = self.next() {
            match b {
                b'"' => return Ok(out),
                b'\\' => match self.next().ok_or(())? {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let hi = self.parse_hex4()?;
                        let ch = if (0xD800..=0xDBFF).contains(&hi) {
                            self.expect(b'\\')?;
                            self.expect(b'u')?;
                            let lo = self.parse_hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&lo) {
                                return Err(());
                            }
                            let cp = 0x10000 + (((hi as u32 - 0xD800) << 10) | (lo as u32 - 0xDC00));
                            char::from_u32(cp).ok_or(())?
                        } else if (0xDC00..=0xDFFF).contains(&hi) {
                            return Err(());
                        } else {
                            char::from_u32(hi as u32).ok_or(())?
                        };
                        out.push(ch);
                    }
                    _ => return Err(()),
                },
                0x00..=0x1F => return Err(()),
                0x20..=0x7F => out.push(b as char),
                _ => {
                    let start = self.pos - 1;
                    let width = if b & 0xE0 == 0xC0 {
                        2
                    } else if b & 0xF0 == 0xE0 {
                        3
                    } else if b & 0xF8 == 0xF0 {
                        4
                    } else {
                        return Err(());
                    };
                    let end = start + width;
                    if end > self.bytes.len() {
                        return Err(());
                    }
                    let slice = std::str::from_utf8(&self.bytes[start..end]).map_err(|_| ())?;
                    out.push_str(slice);
                    self.pos = end;
                }
            }
        }
        Err(())
    }
}

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

fn sha256_hex(msg: &[u8]) -> String {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (msg.len() as u64) * 8;
    let mut padded = Vec::with_capacity(((msg.len() + 9 + 63) / 64) * 64);
    padded.extend_from_slice(msg);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 64];
    for chunk in padded.chunks_exact(64) {
        for (i, word) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(SHA256_K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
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

    let mut hex = String::with_capacity(64);
    for word in h {
        let _ = write!(hex, "{:08x}", word);
    }
    hex
}
