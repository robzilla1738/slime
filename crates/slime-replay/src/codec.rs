use slime_vm::{restore_world, snapshot_world, Value, WorldSnapshot};

use crate::error::ReplayError;
use crate::tape::{
    AssertOp, DeterminismProfile, Tape, TapeAssertion, TapeHeader, MAX_STRING_LEN, MAX_TAPE_BYTES,
    MAX_TAPE_EVENTS,
};

const TAPE_MAGIC: &[u8; 8] = b"SLMTAPE1";

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Encodes a `Tape<Value>` into the portable, checksummed `.tape` binary format.
pub fn encode_tape_bin(tape: &Tape<Value>) -> Result<Vec<u8>, ReplayError> {
    tape.validate()?;
    let mut body = Vec::new();
    body.extend_from_slice(&tape.header.version.to_le_bytes());
    body.extend_from_slice(&tape.header.schema_hash.to_le_bytes());
    body.push(tape.header.profile as u8);
    body.extend_from_slice(&tape.header.tick_rate_hz.to_le_bytes());
    body.extend_from_slice(&tape.header.seed.to_le_bytes());
    body.extend_from_slice(&tape.header.initial_state_hash.to_le_bytes());
    write_str(&tape.header.code_identity, &mut body)?;
    write_str(&tape.header.asset_identity, &mut body)?;

    body.extend_from_slice(&(tape.inputs.len() as u32).to_le_bytes());
    for inp in &tape.inputs {
        let snap = snapshot_world(inp).map_err(|code| ReplayError::InvalidTape {
            reason: format!("input cannot be serialized ({:?})", code),
        })?;
        body.extend_from_slice(&(snap.bytes.len() as u32).to_le_bytes());
        body.extend_from_slice(&snap.bytes);
    }

    body.extend_from_slice(&(tape.assertions.len() as u32).to_le_bytes());
    for a in &tape.assertions {
        write_str(&a.name, &mut body)?;
        body.extend_from_slice(&a.tick.to_le_bytes());
        write_str(&a.field_path, &mut body)?;
        body.push(a.op as u8);
        body.extend_from_slice(&a.expected_i64.to_le_bytes());
    }

    let total = 8 + body.len() + 8;
    if total > MAX_TAPE_BYTES {
        return Err(ReplayError::InvalidTape {
            reason: format!("encoded tape ({} bytes) exceeds MAX_TAPE_BYTES ({})", total, MAX_TAPE_BYTES),
        });
    }
    let checksum = fnv1a64(&body);
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(TAPE_MAGIC);
    out.extend_from_slice(&body);
    out.extend_from_slice(&checksum.to_le_bytes());
    Ok(out)
}

/// Strictly decodes a binary `.tape` payload, rejecting bad magic, truncated data,
/// trailing bytes, oversized allocations, checksum mismatches, or invalid headers.
pub fn decode_tape_bin(bytes: &[u8]) -> Result<Tape<Value>, ReplayError> {
    if bytes.len() > MAX_TAPE_BYTES {
        return Err(ReplayError::InvalidTape {
            reason: format!("tape size {} exceeds MAX_TAPE_BYTES ({})", bytes.len(), MAX_TAPE_BYTES),
        });
    }
    if bytes.len() < 16 {
        return Err(ReplayError::InvalidTape {
            reason: "tape payload too short (truncated)".into(),
        });
    }
    if &bytes[..8] != TAPE_MAGIC {
        return Err(ReplayError::InvalidTape {
            reason: "invalid .tape magic header".into(),
        });
    }
    let body = &bytes[8..bytes.len() - 8];
    let chk_bytes = &bytes[bytes.len() - 8..];
    let expected_chk = u64::from_le_bytes([
        chk_bytes[0], chk_bytes[1], chk_bytes[2], chk_bytes[3], chk_bytes[4], chk_bytes[5],
        chk_bytes[6], chk_bytes[7],
    ]);
    let actual_chk = fnv1a64(body);
    if expected_chk != actual_chk {
        return Err(ReplayError::InvalidTape {
            reason: format!(
                "tape checksum mismatch: expected 0x{:016x}, got 0x{:016x}",
                expected_chk, actual_chk
            ),
        });
    }

    let mut cur = BinCursor { bytes: body, pos: 0 };
    let version = cur.read_u16()?;
    let schema_hash = cur.read_u64()?;
    let profile_raw = cur.read_u8()?;
    let profile = DeterminismProfile::from_u8(profile_raw).ok_or_else(|| ReplayError::InvalidTape {
        reason: format!("invalid determinism profile {}", profile_raw),
    })?;
    let tick_rate_hz = cur.read_u32()?;
    let seed = cur.read_u64()?;
    let initial_state_hash = cur.read_u64()?;
    let code_identity = cur.read_str()?;
    let asset_identity = cur.read_str()?;

    let event_count = cur.read_u32()? as usize;
    if event_count > MAX_TAPE_EVENTS {
        return Err(ReplayError::InvalidTape {
            reason: format!("event count {} exceeds MAX_TAPE_EVENTS", event_count),
        });
    }
    let mut inputs = Vec::with_capacity(event_count.min(1024));
    for _ in 0..event_count {
        let len = cur.read_u32()? as usize;
        if len > MAX_TAPE_BYTES {
            return Err(ReplayError::InvalidTape {
                reason: "event payload length exceeds MAX_TAPE_BYTES".into(),
            });
        }
        let raw = cur.read_bytes(len)?.to_vec();
        let val = restore_world(&WorldSnapshot { bytes: raw })
            .map_err(|e| ReplayError::InvalidTape { reason: format!("corrupt input value: {}", e) })?;
        inputs.push(val);
    }

    let assert_count = cur.read_u32()? as usize;
    if assert_count > MAX_TAPE_EVENTS {
        return Err(ReplayError::InvalidTape {
            reason: "assertion count exceeds limit".into(),
        });
    }
    let mut assertions = Vec::with_capacity(assert_count.min(256));
    for _ in 0..assert_count {
        let name = cur.read_str()?;
        let tick = cur.read_u32()?;
        let field_path = cur.read_str()?;
        let op_raw = cur.read_u8()?;
        let op = AssertOp::from_u8(op_raw).ok_or_else(|| ReplayError::InvalidTape {
            reason: format!("invalid assert op {}", op_raw),
        })?;
        let expected_i64 = cur.read_u64()? as i64;
        assertions.push(TapeAssertion {
            name,
            tick,
            field_path,
            op,
            expected_i64,
        });
    }

    if cur.pos != cur.bytes.len() {
        return Err(ReplayError::InvalidTape {
            reason: "unexpected trailing bytes in .tape payload".into(),
        });
    }

    let tape = Tape {
        header: TapeHeader {
            version,
            schema_hash,
            profile,
            tick_rate_hz,
            seed,
            initial_state_hash,
            code_identity,
            asset_identity,
        },
        inputs,
        assertions,
    };
    tape.validate()?;
    Ok(tape)
}

fn write_str(s: &str, out: &mut Vec<u8>) -> Result<(), ReplayError> {
    if s.len() > MAX_STRING_LEN {
        return Err(ReplayError::InvalidTape {
            reason: format!("string length {} exceeds MAX_STRING_LEN", s.len()),
        });
    }
    out.extend_from_slice(&(s.len() as u32).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
    Ok(())
}

struct BinCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> BinCursor<'a> {
    fn read_bytes(&mut self, n: usize) -> Result<&'a [u8], ReplayError> {
        let end = self.pos.checked_add(n).ok_or_else(|| ReplayError::InvalidTape {
            reason: "cursor overflow".into(),
        })?;
        if end > self.bytes.len() {
            return Err(ReplayError::InvalidTape {
                reason: "unexpected EOF in .tape".into(),
            });
        }
        let s = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    fn read_u8(&mut self) -> Result<u8, ReplayError> {
        Ok(self.read_bytes(1)?[0])
    }

    fn read_u16(&mut self) -> Result<u16, ReplayError> {
        let b = self.read_bytes(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn read_u32(&mut self) -> Result<u32, ReplayError> {
        let b = self.read_bytes(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_u64(&mut self) -> Result<u64, ReplayError> {
        let b = self.read_bytes(8)?;
        Ok(u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
    }

    fn read_str(&mut self) -> Result<String, ReplayError> {
        let len = self.read_u32()? as usize;
        if len > MAX_STRING_LEN {
            return Err(ReplayError::InvalidTape {
                reason: format!("string length {} exceeds MAX_STRING_LEN", len),
            });
        }
        let raw = self.read_bytes(len)?;
        String::from_utf8(raw.to_vec()).map_err(|e| ReplayError::InvalidTape {
            reason: format!("invalid utf-8 string: {}", e),
        })
    }
}

/// Encodes a `Tape<Value>` as strictly escaped JSON for human-readable fixtures & CI diffs.
pub fn encode_tape_json(tape: &Tape<Value>) -> Result<String, ReplayError> {
    tape.validate()?;
    let mut s = String::from("{\n");
    s.push_str(&format!("  \"version\": {},\n", tape.header.version));
    s.push_str(&format!("  \"schema_hash\": \"{:016x}\",\n", tape.header.schema_hash));
    s.push_str(&format!("  \"profile\": \"{}\",\n", tape.header.profile.as_str()));
    s.push_str(&format!("  \"tick_rate_hz\": {},\n", tape.header.tick_rate_hz));
    s.push_str(&format!("  \"seed\": {},\n", tape.header.seed));
    s.push_str(&format!(
        "  \"initial_state_hash\": \"{:016x}\",\n",
        tape.header.initial_state_hash
    ));
    s.push_str("  \"code_identity\": ");
    push_json_str(&tape.header.code_identity, &mut s);
    s.push_str(",\n  \"asset_identity\": ");
    push_json_str(&tape.header.asset_identity, &mut s);
    s.push_str(",\n  \"inputs_hex\": [");
    for (i, inp) in tape.inputs.iter().enumerate() {
        if i > 0 {
            s.push_str(", ");
        }
        let snap = snapshot_world(inp).map_err(|code| ReplayError::InvalidTape {
            reason: format!("input cannot be serialized ({:?})", code),
        })?;
        s.push('"');
        for b in snap.bytes {
            s.push_str(&format!("{:02x}", b));
        }
        s.push('"');
    }
    s.push_str("],\n  \"assertions\": [");
    for (i, a) in tape.assertions.iter().enumerate() {
        if i > 0 {
            s.push_str(", ");
        }
        s.push_str("{\"name\": ");
        push_json_str(&a.name, &mut s);
        s.push_str(&format!(", \"tick\": {}, \"field_path\": ", a.tick));
        push_json_str(&a.field_path, &mut s);
        s.push_str(&format!(
            ", \"op\": \"{}\", \"expected_i64\": {}}}",
            a.op.as_str(),
            a.expected_i64
        ));
    }
    s.push_str("]\n}\n");
    Ok(s)
}

/// Strictly decodes a JSON `.tape` emitted by `encode_tape_json`.
pub fn decode_tape_json(input: &str) -> Result<Tape<Value>, ReplayError> {
    if input.len() > MAX_TAPE_BYTES * 2 {
        return Err(ReplayError::InvalidTape {
            reason: "JSON tape exceeds maximum size".into(),
        });
    }
    let mut p = JsonParser {
        bytes: input.as_bytes(),
        pos: 0,
    };
    p.skip_ws();
    p.expect(b'{')?;
    let mut header = TapeHeader::default();
    let mut seen_version = false;
    let mut inputs = Vec::new();
    let mut assertions = Vec::new();

    p.skip_ws();
    if p.peek() == Some(b'}') {
        return Err(ReplayError::InvalidTape {
            reason: "empty JSON tape object".into(),
        });
    }

    loop {
        p.skip_ws();
        let key = p.parse_str()?;
        p.skip_ws();
        p.expect(b':')?;
        p.skip_ws();
        match key.as_str() {
            "version" => {
                header.version = u16::try_from(p.parse_u64()?).map_err(|_| ReplayError::InvalidTape {
                    reason: "version out of u16 range".into(),
                })?;
                seen_version = true;
            }
            "schema_hash" => {
                let h = p.parse_str()?;
                header.schema_hash = u64::from_str_radix(&h, 16).map_err(|_| ReplayError::InvalidTape {
                    reason: "invalid hex schema_hash".into(),
                })?;
            }
            "profile" => {
                let s = p.parse_str()?;
                header.profile = DeterminismProfile::parse(&s).ok_or_else(|| ReplayError::InvalidTape {
                    reason: format!("unknown determinism profile `{}`", s),
                })?;
            }
            "tick_rate_hz" => {
                header.tick_rate_hz = u32::try_from(p.parse_u64()?).map_err(|_| ReplayError::InvalidTape {
                    reason: "tick_rate_hz out of u32 range".into(),
                })?;
            }
            "seed" => {
                header.seed = p.parse_u64()?;
            }
            "initial_state_hash" => {
                let h = p.parse_str()?;
                header.initial_state_hash = u64::from_str_radix(&h, 16).map_err(|_| ReplayError::InvalidTape {
                    reason: "invalid hex initial_state_hash".into(),
                })?;
            }
            "code_identity" => header.code_identity = p.parse_str()?,
            "asset_identity" => header.asset_identity = p.parse_str()?,
            "inputs_hex" => {
                p.expect(b'[')?;
                p.skip_ws();
                if p.peek() != Some(b']') {
                    loop {
                        if inputs.len() >= MAX_TAPE_EVENTS {
                            return Err(ReplayError::InvalidTape {
                                reason: "too many inputs in JSON tape".into(),
                            });
                        }
                        p.skip_ws();
                        let hx = p.parse_str()?;
                        let raw = decode_hex(&hx)?;
                        let val = restore_world(&WorldSnapshot { bytes: raw }).map_err(|e| {
                            ReplayError::InvalidTape {
                                reason: format!("invalid input snapshot in JSON: {}", e),
                            }
                        })?;
                        inputs.push(val);
                        p.skip_ws();
                        match p.peek() {
                            Some(b',') => {
                                p.pos += 1;
                            }
                            Some(b']') => break,
                            _ => {
                                return Err(ReplayError::InvalidTape {
                                    reason: "expected `,` or `]` in inputs_hex".into(),
                                })
                            }
                        }
                    }
                }
                p.expect(b']')?;
            }
            "assertions" => {
                p.expect(b'[')?;
                p.skip_ws();
                if p.peek() != Some(b']') {
                    loop {
                        p.skip_ws();
                        p.expect(b'{')?;
                        let mut name = String::new();
                        let mut tick = 0u32;
                        let mut field_path = String::new();
                        let mut op = AssertOp::Eq;
                        let mut expected_i64 = 0i64;
                        loop {
                            p.skip_ws();
                            let ak = p.parse_str()?;
                            p.skip_ws();
                            p.expect(b':')?;
                            p.skip_ws();
                            match ak.as_str() {
                                "name" => name = p.parse_str()?,
                                "tick" => {
                                    tick = u32::try_from(p.parse_u64()?).map_err(|_| {
                                        ReplayError::InvalidTape {
                                            reason: "assertion tick out of range".into(),
                                        }
                                    })?
                                }
                                "field_path" => field_path = p.parse_str()?,
                                "op" => {
                                    let s = p.parse_str()?;
                                    op = AssertOp::parse(&s).ok_or_else(|| ReplayError::InvalidTape {
                                        reason: format!("invalid assert op `{}`", s),
                                    })?;
                                }
                                "expected_i64" => expected_i64 = p.parse_i64()?,
                                other => {
                                    return Err(ReplayError::InvalidTape {
                                        reason: format!("unknown assertion field `{}`", other),
                                    })
                                }
                            }
                            p.skip_ws();
                            match p.peek() {
                                Some(b',') => p.pos += 1,
                                Some(b'}') => {
                                    p.pos += 1;
                                    break;
                                }
                                _ => {
                                    return Err(ReplayError::InvalidTape {
                                        reason: "expected `,` or `}` in assertion".into(),
                                    })
                                }
                            }
                        }
                        assertions.push(TapeAssertion {
                            name,
                            tick,
                            field_path,
                            op,
                            expected_i64,
                        });
                        p.skip_ws();
                        match p.peek() {
                            Some(b',') => p.pos += 1,
                            Some(b']') => break,
                            _ => {
                                return Err(ReplayError::InvalidTape {
                                    reason: "expected `,` or `]` in assertions".into(),
                                })
                            }
                        }
                    }
                }
                p.expect(b']')?;
            }
            other => {
                return Err(ReplayError::InvalidTape {
                    reason: format!("unknown JSON tape field `{}`", other),
                })
            }
        }
        p.skip_ws();
        match p.peek() {
            Some(b',') => p.pos += 1,
            Some(b'}') => {
                p.pos += 1;
                break;
            }
            _ => {
                return Err(ReplayError::InvalidTape {
                    reason: "expected `,` or `}` in JSON tape".into(),
                })
            }
        }
    }
    p.skip_ws();
    if p.pos != p.bytes.len() {
        return Err(ReplayError::InvalidTape {
            reason: "trailing content after JSON tape".into(),
        });
    }
    if !seen_version {
        return Err(ReplayError::InvalidTape {
            reason: "missing required `version` field".into(),
        });
    }
    let tape = Tape {
        header,
        inputs,
        assertions,
    };
    tape.validate()?;
    Ok(tape)
}

fn push_json_str(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn decode_hex(s: &str) -> Result<Vec<u8>, ReplayError> {
    if !s.len().is_multiple_of(2) {
        return Err(ReplayError::InvalidTape {
            reason: "odd-length hex string".into(),
        });
    }
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len() / 2);
    for pair in b.as_chunks::<2>().0 {
        let hi = hex_nibble(pair[0])?;
        let lo = hex_nibble(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn hex_nibble(c: u8) -> Result<u8, ReplayError> {
    match c {
        b'0'..=b'9' => Ok(c - b'0'),
        b'a'..=b'f' => Ok(c - b'a' + 10),
        b'A'..=b'F' => Ok(c - b'A' + 10),
        _ => Err(ReplayError::InvalidTape {
            reason: "invalid hex digit".into(),
        }),
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\n' | b'\r' | b'\t')) {
            self.pos += 1;
        }
    }

    fn expect(&mut self, b: u8) -> Result<(), ReplayError> {
        if self.peek() == Some(b) {
            self.pos += 1;
            Ok(())
        } else {
            Err(ReplayError::InvalidTape {
                reason: format!("expected `{}` at byte {}", b as char, self.pos),
            })
        }
    }

    fn parse_str(&mut self) -> Result<String, ReplayError> {
        self.expect(b'"')?;
        let mut out = Vec::new();
        while let Some(b) = self.peek() {
            self.pos += 1;
            match b {
                b'"' => {
                    return String::from_utf8(out).map_err(|e| ReplayError::InvalidTape {
                        reason: format!("invalid utf-8 in JSON string: {}", e),
                    });
                }
                b'\\' => {
                    let esc = self.peek().ok_or_else(|| ReplayError::InvalidTape {
                        reason: "unterminated escape in JSON string".into(),
                    })?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push(b'"'),
                        b'\\' => out.push(b'\\'),
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'u' => {
                            let mut val = 0u16;
                            for _ in 0..4 {
                                let d = self.peek().ok_or_else(|| ReplayError::InvalidTape {
                                    reason: "truncated \\u escape in JSON string".into(),
                                })?;
                                self.pos += 1;
                                val = (val << 4) | (hex_nibble(d)? as u16);
                            }
                            let ch = char::from_u32(val as u32).ok_or_else(|| ReplayError::InvalidTape {
                                reason: "invalid unicode scalar in \\u escape".into(),
                            })?;
                            let mut buf = [0u8; 4];
                            out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                        }
                        _ => {
                            return Err(ReplayError::InvalidTape {
                                reason: "unsupported escape in JSON string".into(),
                            })
                        }
                    }
                }
                c => {
                    out.push(c);
                    if out.len() > MAX_STRING_LEN * 2 {
                        return Err(ReplayError::InvalidTape {
                            reason: "JSON string exceeds length limit".into(),
                        });
                    }
                }
            }
        }
        Err(ReplayError::InvalidTape {
            reason: "unterminated JSON string".into(),
        })
    }

    fn parse_u64(&mut self) -> Result<u64, ReplayError> {
        let start = self.pos;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        if self.pos == start {
            return Err(ReplayError::InvalidTape {
                reason: format!("expected integer at byte {}", self.pos),
            });
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| {
            ReplayError::InvalidTape {
                reason: "invalid integer bytes".into(),
            }
        })?;
        s.parse::<u64>().map_err(|_| ReplayError::InvalidTape {
            reason: "integer out of u64 range".into(),
        })
    }

    fn parse_i64(&mut self) -> Result<i64, ReplayError> {
        let neg = if self.peek() == Some(b'-') {
            self.pos += 1;
            true
        } else {
            false
        };
        let mag = self.parse_u64()?;
        if neg {
            if mag == (i64::MAX as u64) + 1 {
                Ok(i64::MIN)
            } else if mag <= i64::MAX as u64 {
                Ok(-(mag as i64))
            } else {
                Err(ReplayError::InvalidTape {
                    reason: "negative integer out of i64 range".into(),
                })
            }
        } else {
            i64::try_from(mag).map_err(|_| ReplayError::InvalidTape {
                reason: "integer out of i64 range".into(),
            })
        }
    }
}
