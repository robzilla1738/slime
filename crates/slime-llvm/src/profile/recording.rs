//! Converts `slime-pgo-profile v1` text files and `.slimerun` (`SLMRUN01`/`SLMRUN02`)
//! recordings into validated [`ProfileData`] without introducing a crate cycle
//! against `slime-replay`.

use std::collections::BTreeMap;

use slime_mir::opt::ProfileData;

const SLMRUN01_MAGIC: &[u8; 8] = b"SLMRUN01";
const SLMRUN02_MAGIC: &[u8; 8] = b"SLMRUN02";
const SLMRNG01_MAGIC: &[u8; 8] = b"SLMRNG01";
const MAX_SLMRUN02_FRAME: usize = 16 * 1024 * 1024;
const MAX_SLMRUN02_BYTES: usize = 64 * 1024 * 1024;

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3u64);
    }
    h
}

/// Parses either a canonical `slime-pgo-profile v1` file or a `.slimerun`
/// (`SLMRUN01` / `SLMRUN02`) recording archive into a verified [`ProfileData`].
///
/// For `SLMRNG01` crash-safe mmap rings, callers with access to `slime-replay`
/// should recover the ring via `slime_replay::recover_ring` and pass the
/// recovered `SLMRUN02` bytes here.
pub fn parse_profile_or_recording(
    bytes: &[u8],
    default_target_triple: &str,
    compiler_version: &str,
) -> Result<ProfileData, String> {
    if bytes.starts_with(b"slime-pgo-profile v") {
        let text = std::str::from_utf8(bytes)
            .map_err(|_| "profile file is not valid UTF-8".to_owned())?;
        return ProfileData::decode_text(text);
    }
    if bytes.starts_with(SLMRUN02_MAGIC) {
        return extract_slmrun02(bytes, default_target_triple, compiler_version);
    }
    if bytes.starts_with(SLMRUN01_MAGIC) {
        return extract_slmrun01(bytes, default_target_triple, compiler_version);
    }
    if bytes.starts_with(SLMRNG01_MAGIC) {
        return Err(
            "SLMRNG01 mmap ring must be recovered to SLMRUN02 via slime-replay before profile extraction"
                .to_owned(),
        );
    }
    Err("unrecognized profile or recording format (expected slime-pgo-profile v1, SLMRUN02, or SLMRUN01)".to_owned())
}

fn extract_slmrun02(
    bytes: &[u8],
    default_target_triple: &str,
    compiler_version: &str,
) -> Result<ProfileData, String> {
    if bytes.len() > MAX_SLMRUN02_BYTES {
        return Err(format!(
            "SLMRUN02 archive ({} bytes) exceeds limit {MAX_SLMRUN02_BYTES}",
            bytes.len()
        ));
    }
    if bytes.len() < 8 + 4 + 8 {
        return Err("truncated SLMRUN02 header".to_owned());
    }
    let mut pos = 8usize;
    let hdr_len = read_u32_le(bytes, pos)? as usize;
    pos += 4;
    let hdr_csum = read_u64_le(bytes, pos)?;
    pos += 8;
    if hdr_len > MAX_SLMRUN02_FRAME || pos + hdr_len > bytes.len() {
        return Err("SLMRUN02 header truncated or oversized".to_owned());
    }
    let hdr_slice = &bytes[pos..pos + hdr_len];
    if fnv1a64(hdr_slice) != hdr_csum {
        return Err("SLMRUN02 header checksum mismatch".to_owned());
    }
    let hdr_text =
        std::str::from_utf8(hdr_slice).map_err(|_| "SLMRUN02 header is not UTF-8".to_owned())?;
    let hdr_trimmed = hdr_text.trim();
    if !hdr_trimmed.starts_with('{') || !hdr_trimmed.ends_with('}') {
        return Err("SLMRUN02 header is not a JSON object".to_owned());
    }
    if let Some(fv) = extract_json_u64_field(hdr_trimmed, "format_version") {
        if fv != 2 {
            return Err(format!("unsupported SLMRUN02 format_version {fv} (expected 2)"));
        }
    } else {
        return Err("SLMRUN02 header missing `format_version`".to_owned());
    }
    match extract_json_bool_field(hdr_trimmed, "complete") {
        Some(true) => {}
        Some(false) => {
            return Err("incomplete SLMRUN02 recording cannot drive PGO tuning".to_owned());
        }
        None => {
            return Err("SLMRUN02 header missing `complete`".to_owned());
        }
    }
    if let Some(dropped) = extract_json_u64_field(hdr_trimmed, "dropped_events") {
        if dropped > 0 {
            return Err(format!(
                "SLMRUN02 recording has {dropped} dropped event(s); refusing incomplete profile"
            ));
        }
    }
    // Explicit empty or placeholder `"local"` target_triple in SLMRUN02 must fail closed;
    // legacy recordings that omit the field fall back only to a concrete default triple.
    let target = match extract_json_str_field(hdr_trimmed, "target_triple") {
        Some(s) if matches!(s.trim(), "" | "local") => {
            return Err(format!(
                "SLMRUN02 recording has non-concrete target_triple `{s}`"
            ));
        }
        Some(s) => s,
        None => {
            if matches!(default_target_triple.trim(), "" | "local") {
                return Err(format!(
                    "SLMRUN02 recording omits target_triple and default target `{default_target_triple}` is not concrete"
                ));
            }
            default_target_triple.to_owned()
        }
    };
    let mut profile = ProfileData::new(target, compiler_version);
    pos += hdr_len;

    let mut last_seq = 0u64;
    let mut saw_any_frame = false;
    while pos < bytes.len() {
        if pos + 22 > bytes.len() {
            return Err(format!("truncated SLMRUN02 frame header at byte {pos}"));
        }
        let len = read_u32_le(bytes, pos)? as usize;
        let seq = read_u64_le(bytes, pos + 4)?;
        let kind_raw = read_u16_le(bytes, pos + 12)?;
        let csum = read_u64_le(bytes, pos + 14)?;
        pos += 22;
        if len > MAX_SLMRUN02_FRAME || pos + len > bytes.len() {
            return Err(format!("truncated or oversized SLMRUN02 frame at seq {seq}"));
        }
        if !matches!(kind_raw, 1..=12 | 16..=29) {
            return Err(format!("unknown SLMRUN02 event kind {kind_raw} at seq {seq}"));
        }
        let payload = &bytes[pos..pos + len];
        let mut csum_buf = Vec::with_capacity(10 + len);
        csum_buf.extend_from_slice(&seq.to_le_bytes());
        csum_buf.extend_from_slice(&kind_raw.to_le_bytes());
        csum_buf.extend_from_slice(payload);
        if fnv1a64(&csum_buf) != csum {
            return Err(format!("SLMRUN02 frame checksum mismatch at seq {seq}"));
        }
        if saw_any_frame && seq <= last_seq {
            return Err(format!(
                "SLMRUN02 non-monotonic sequence {seq} after {last_seq}"
            ));
        }
        saw_any_frame = true;
        last_seq = seq;

        let text =
            std::str::from_utf8(payload).map_err(|_| format!("SLMRUN02 frame {seq} not UTF-8"))?;
        let trimmed = text.trim();
        if !trimmed.starts_with('{') || !trimmed.ends_with('}') {
            return Err(format!("SLMRUN02 frame {seq} payload is not a JSON object"));
        }
        if let Some(span_obj) = extract_json_object_field(trimmed, "span") {
            if let Some(func) = extract_json_str_field(span_obj, "func") {
                if !func.is_empty() && is_safe_ident(&func) {
                    profile.record_func(func, 1);
                }
            }
        }
        pos += len;
    }

    Ok(profile)
}

fn slmrun01_event_kind_name(raw: u16) -> Option<&'static str> {
    match raw {
        1 => Some("cap_call"),
        2 => Some("fs_meta_ref"),
        3 => Some("cancel"),
        4 => Some("request_start"),
        5 => Some("tx_prestate"),
        6 => Some("tx_commit_intent"),
        7 => Some("tx_outcome"),
        8 => Some("response_sent"),
        9 => Some("client_disconnect"),
        10 => Some("record_gap"),
        11 => Some("handle_open"),
        12 => Some("handle_close"),
        16 => Some("chan_send"),
        17 => Some("chan_recv"),
        18 => Some("lock_acquire"),
        19 => Some("lock_release"),
        20 => Some("atomic_load"),
        21 => Some("atomic_store"),
        22 => Some("chan_close"),
        23 => Some("chan_try_send"),
        24 => Some("chan_wait"),
        25 => Some("chan_wake"),
        26 => Some("chan_timeout"),
        27 => Some("chan_cancel"),
        28 => Some("task_park"),
        29 => Some("task_resume"),
        _ => None,
    }
}

fn extract_slmrun01(
    bytes: &[u8],
    _default_target_triple: &str,
    compiler_version: &str,
) -> Result<ProfileData, String> {
    if bytes.len() > MAX_SLMRUN02_BYTES {
        return Err(format!(
            "SLMRUN01 archive ({} bytes) exceeds limit {MAX_SLMRUN02_BYTES}",
            bytes.len()
        ));
    }
    if bytes.len() < 16 {
        return Err("truncated SLMRUN01 archive".to_owned());
    }
    let body = &bytes[8..bytes.len() - 8];
    let want_csum = read_u64_le(bytes, bytes.len() - 8)?;
    if fnv1a64(body) != want_csum {
        return Err("SLMRUN01 checksum mismatch".to_owned());
    }
    let mut pos = 0usize;
    let version = read_u16_le(body, pos)?;
    pos += 2;
    if version != 1 {
        return Err(format!("unsupported SLMRUN01 version {version}"));
    }
    // Skip build_sha256 (32) + iface_sha256 (32).
    pos = pos
        .checked_add(64)
        .filter(|&p| p <= body.len())
        .ok_or_else(|| "truncated SLMRUN01 header digests".to_owned())?;
    let triple_len = read_u32_le(body, pos)? as usize;
    pos += 4;
    let triple_end = pos
        .checked_add(triple_len)
        .filter(|&p| p <= body.len())
        .ok_or_else(|| "truncated SLMRUN01 target_triple".to_owned())?;
    let raw_triple = std::str::from_utf8(&body[pos..triple_end])
        .map_err(|_| "invalid UTF-8 in SLMRUN01 target_triple".to_owned())?;
    let target = if matches!(raw_triple.trim(), "" | "local") {
        return Err(format!(
            "SLMRUN01 recording has non-concrete target_triple `{raw_triple}`"
        ));
    } else {
        raw_triple.to_owned()
    };
    let mut profile = ProfileData::new(target, compiler_version);
    // Header tail: seed (8) + fidelity (1) + portable (1) + ring_tasks (4) + ring_bytes_per_task (4).
    pos = triple_end;
    if pos + 18 + 4 > body.len() {
        return Err("truncated SLMRUN01 header fields".to_owned());
    }
    let fidelity = body[pos + 8];
    let portable = body[pos + 9];
    if fidelity > 2 {
        return Err(format!("invalid SLMRUN01 fidelity {fidelity}"));
    }
    if portable > 1 {
        return Err(format!("invalid SLMRUN01 portable flag {portable}"));
    }
    pos += 18;
    let events_len = read_u32_le(body, pos)? as usize;
    pos += 4;
    // Each serialized RunEvent is 34 bytes: task_id(4) + kind(2) + target_id(4) + seq(8) + arg_hash(8) + value(8).
    let events_bytes = events_len
        .checked_mul(34)
        .ok_or_else(|| "SLMRUN01 event count overflows size".to_owned())?;
    let events_end = pos
        .checked_add(events_bytes)
        .filter(|&p| p <= body.len())
        .ok_or_else(|| "truncated SLMRUN01 events".to_owned())?;
    while pos < events_end {
        let kind_raw = read_u16_le(body, pos + 4)?;
        let target_id = read_u32_le(body, pos + 6)?;
        let kind_name = slmrun01_event_kind_name(kind_raw)
            .ok_or_else(|| format!("unknown SLMRUN01 event kind {kind_raw}"))?;
        profile.record_func(format!("slimerun.{kind_name}.{target_id}"), 1);
        pos += 34;
    }
    Ok(profile)
}

/// Counts recorded HTTP responses and DB sites inside a `SLMRUN02` archive for
/// diagnostic reporting and verification summaries.
pub fn summarize_slmrun02(bytes: &[u8]) -> Result<BTreeMap<String, u64>, String> {
    if bytes.len() > MAX_SLMRUN02_BYTES {
        return Err(format!(
            "SLMRUN02 archive ({} bytes) exceeds limit {MAX_SLMRUN02_BYTES}",
            bytes.len()
        ));
    }
    if !bytes.starts_with(SLMRUN02_MAGIC) || bytes.len() < 20 {
        return Err("invalid SLMRUN02 archive".to_owned());
    }
    let mut pos = 8usize;
    let hdr_len = read_u32_le(bytes, pos)? as usize;
    pos += 4;
    let hdr_csum = read_u64_le(bytes, pos)?;
    pos += 8;
    if hdr_len > MAX_SLMRUN02_FRAME || pos + hdr_len > bytes.len() {
        return Err("SLMRUN02 header truncated or oversized".to_owned());
    }
    if fnv1a64(&bytes[pos..pos + hdr_len]) != hdr_csum {
        return Err("SLMRUN02 header checksum mismatch".to_owned());
    }
    pos += hdr_len;
    let mut counts = BTreeMap::new();
    let mut last_seq = 0u64;
    let mut saw_any = false;
    while pos < bytes.len() {
        if pos + 22 > bytes.len() {
            return Err(format!("truncated SLMRUN02 frame header at byte {pos}"));
        }
        let len = read_u32_le(bytes, pos)? as usize;
        let seq = read_u64_le(bytes, pos + 4)?;
        let kind_raw = read_u16_le(bytes, pos + 12)?;
        let csum = read_u64_le(bytes, pos + 14)?;
        pos += 22;
        if len > MAX_SLMRUN02_FRAME || pos + len > bytes.len() {
            return Err(format!("truncated SLMRUN02 frame at seq {seq}"));
        }
        let payload = &bytes[pos..pos + len];
        let mut csum_buf = Vec::with_capacity(10 + len);
        csum_buf.extend_from_slice(&seq.to_le_bytes());
        csum_buf.extend_from_slice(&kind_raw.to_le_bytes());
        csum_buf.extend_from_slice(payload);
        if fnv1a64(&csum_buf) != csum {
            return Err(format!("SLMRUN02 frame checksum mismatch at seq {seq}"));
        }
        if saw_any && seq <= last_seq {
            return Err(format!(
                "SLMRUN02 non-monotonic sequence {seq} after {last_seq}"
            ));
        }
        saw_any = true;
        last_seq = seq;
        let key = format!("kind_{kind_raw}");
        *counts.entry(key).or_insert(0) += 1;
        pos += len;
    }
    Ok(counts)
}

fn read_u16_le(bytes: &[u8], off: usize) -> Result<u16, String> {
    let slice = bytes
        .get(off..off + 2)
        .ok_or_else(|| format!("unexpected EOF at byte {off}"))?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(bytes: &[u8], off: usize) -> Result<u32, String> {
    let slice = bytes
        .get(off..off + 4)
        .ok_or_else(|| format!("unexpected EOF at byte {off}"))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_u64_le(bytes: &[u8], off: usize) -> Result<u64, String> {
    let slice = bytes
        .get(off..off + 8)
        .ok_or_else(|| format!("unexpected EOF at byte {off}"))?;
    Ok(u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

fn is_safe_ident(s: &str) -> bool {
    s.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'$' | b':'))
}

fn find_json_key_value<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("\"{key}\"");
    let bytes = json.as_bytes();
    let mut i = 0usize;
    let mut depth = 0i32;
    let mut in_str = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'{' | b'[' => {
                depth += 1;
                i += 1;
            }
            b'}' | b']' => {
                depth -= 1;
                i += 1;
            }
            b'"' if depth == 1 && json[i..].starts_with(&needle) => {
                let mut j = i + needle.len();
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b':' {
                    j += 1;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    return Some(&json[j..]);
                }
                i += needle.len();
            }
            b'"' => {
                in_str = true;
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

fn extract_json_u64_field(json: &str, key: &str) -> Option<u64> {
    let rest = find_json_key_value(json, key)?;
    let end = rest
        .bytes()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(rest.len());
    (end > 0).then(|| rest[..end].parse::<u64>().ok()).flatten()
}

fn extract_json_bool_field(json: &str, key: &str) -> Option<bool> {
    let rest = find_json_key_value(json, key)?;
    if rest.starts_with("true") {
        Some(true)
    } else if rest.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

fn extract_json_str_field(json: &str, key: &str) -> Option<String> {
    let rest = find_json_key_value(json, key)?;
    let rest = rest.strip_prefix('"')?;
    let bytes = rest.as_bytes();
    let mut out = String::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' {
            return Some(out);
        }
        if b == b'\\' {
            i += 1;
            let esc = *bytes.get(i)?;
            match esc {
                b'"' => out.push('"'),
                b'\\' => out.push('\\'),
                b'/' => out.push('/'),
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                b'u' => {
                    let hex = rest.get(i + 1..i + 5)?;
                    let code = u32::from_str_radix(hex, 16).ok()?;
                    let ch = char::from_u32(code)?;
                    out.push(ch);
                    i += 4;
                }
                _ => return None,
            }
            i += 1;
        } else {
            let ch = rest[i..].chars().next()?;
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    None
}

fn extract_json_object_field<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let rest = find_json_key_value(json, key)?;
    if !rest.starts_with('{') {
        return None;
    }
    let bytes = rest.as_bytes();
    let mut depth = 0i32;
    let mut in_str = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&rest[..=i]);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}
