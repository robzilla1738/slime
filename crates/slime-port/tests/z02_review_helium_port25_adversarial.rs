//! Independent adversarial review tests for `origin/v0.1.0/fix/jan-port25` (`3dd7559d`).
//!
//! Written strictly from the `crates/slime-port/src` implementation diff and ground-truth
//! Blood v0.0.27 executions before reading the author's test or evidence diffs.

use slime_port::blood;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn find_slime_bin() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("SLIME_BIN") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    let exe = std::env::current_exe().ok()?;
    let cand = exe.parent()?.parent()?.join("slime");
    cand.is_file().then_some(cand)
}

fn fn_body<'a>(src: &'a str, header: &str) -> &'a str {
    let start = src
        .find(header)
        .unwrap_or_else(|| panic!("missing function `{header}` in:\n{src}"));
    let rest = &src[start..];
    let mut depth = 0usize;
    let mut opened = false;
    for (idx, ch) in rest.char_indices() {
        match ch {
            '{' => {
                depth += 1;
                opened = true;
            }
            '}' => {
                depth = depth.saturating_sub(1);
                if opened && depth == 0 {
                    return &rest[..=idx];
                }
            }
            _ => {}
        }
    }
    panic!("unclosed function `{header}` in:\n{rest}");
}

fn run_slime_all_engines(label: &str, slime_source: &str) {
    let Some(slime) = find_slime_bin() else {
        panic!("SLIME_BIN not found; build slime-cli or set SLIME_BIN to run {label}");
    };
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("helium_port25_{label}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    let src_path = dir.join(format!("{label}.slime"));
    fs::write(&src_path, slime_source).expect("write slime source");

    let run = |args: &[&str]| {
        let out = Command::new(&slime)
            .args(args)
            .output()
            .unwrap_or_else(|e| panic!("failed running {:?}: {e}", args));
        assert!(
            out.status.success(),
            "{label}: `slime {}` failed ({})\nstdout:\n{}\nstderr:\n{}\nsource:\n{}",
            args.join(" "),
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
            slime_source
        );
    };

    let src_s = src_path.to_str().expect("utf8 path");
    run(&["check", src_s]);
    run(&["test", "--backend", "vm", src_s]);
    run(&["test", "--backend", "jit", src_s]);

    let native_dir = dir.join(format!("{label}_native"));
    let native_dir_s = native_dir.to_str().expect("utf8 native dir");
    run(&["build", "--target", "native", src_s, "-o", native_dir_s]);
    let native_bin = native_dir.join(label);
    let native_out = Command::new(&native_bin)
        .output()
        .unwrap_or_else(|e| panic!("{label}: failed executing {}: {e}", native_bin.display()));
    assert!(
        native_out.status.success(),
        "{label}: native binary failed ({})\nstdout:\n{}\nstderr:\n{}",
        native_out.status,
        String::from_utf8_lossy(&native_out.stdout),
        String::from_utf8_lossy(&native_out.stderr)
    );

    let wasm_dir = dir.join(format!("{label}_wasm"));
    let wasm_dir_s = wasm_dir.to_str().expect("utf8 wasm dir");
    let wasm_build = Command::new(&slime)
        .args(["build", "--target", "web", src_s, "-o", wasm_dir_s])
        .output()
        .expect("run slime build --target web");
    assert!(
        wasm_build.status.success(),
        "{label}: `slime build --target web` failed ({})\nstdout:\n{}\nstderr:\n{}",
        wasm_build.status,
        String::from_utf8_lossy(&wasm_build.stdout),
        String::from_utf8_lossy(&wasm_build.stderr)
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn static_allocation_free_helpers_and_compact_text_lowering() {
    let src = r#"
pub fn probe_default(raw: [u8], want: str, mut out: [u8], mut at: u64, mut dst: std.bytes.Bytes) -> bool {
    let _ = std.json.str_encoded_len(want)
    std.json.push_str(mut dst, want)
    std.json.put_str(mut out, mut at, want)
    std.json.put(mut out, mut at, want)
    dst.push_i64(-128i8.to_i64())
    let _ = dst.into_str_lossy()
    let _ = std.json.key_str(raw)
    std.json.key_eq(raw, want)
}
"#;
    let m = blood::translate(src, "probe_default.blood", false).expect("translate default");
    let out = &m.slime_source;

    let esc = fn_body(out, "fn _blood_json_escape(");
    let key_eq = fn_body(out, "fn _blood_json_key_eq(");
    for (name, body) in [("_blood_json_escape", esc), ("_blood_json_key_eq", key_eq)] {
        for forbidden in ["Vec", "String", "_BloodText", "_blood_json_buf", "_blood_escape"] {
            assert!(
                !body.contains(forbidden),
                "{name} must stay stack-only without `{forbidden}`:\n{body}"
            );
        }
    }

    for hdr in [
        "fn _blood_json_encoded(",
        "fn _blood_json_str_encoded_len(",
        "fn _blood_json_push_str(",
        "fn _blood_json_raw(",
        "fn _blood_json_string(",
    ] {
        let body = fn_body(out, hdr);
        assert!(
            !body.contains("_blood_json_buf") && !body.contains("_blood_escape"),
            "{hdr} must stream without intermediate heap buffer:\n{body}"
        );
    }

    assert!(out.contains("fn _blood_json_key_str(raw: [u8]) -> Result<String, _BloodJsonBad>"));
    assert!(out.contains("fn _blood_push_i64(mut dst: Vec<u8>, value: i64)"));
    assert!(out.contains("std.io.fmt_i64 as _blood_fmt_i64"));

    // compact_text activates when `@budget` is paired with a `str` struct/enum field.
    let compact_src = format!("struct TextCarrier {{ label: str }}\n@budget(max_heap_allocs: 0)\n{src}");
    let mc = blood::translate(&compact_src, "probe_compact.blood", false).expect("translate compact");
    assert!(
        mc.slime_source
            .contains("fn _blood_json_key_str(raw: [u8]) -> Result<_BloodText, _BloodJsonBad>"),
        "expected _BloodText key_str in compact_text mode:\n{}",
        mc.slime_source
    );
    assert!(
        mc.slime_source
            .contains("fn _blood_bytes_text(take bytes: Vec<u8>) -> _BloodText"),
        "expected _blood_bytes_text in compact_text mode:\n{}",
        mc.slime_source
    );
}

fn json_keys_blood_source(compact: bool) -> String {
    let prefix = if compact {
        "struct TextCarrier { label: str }\n@budget(max_heap_allocs: 0)\n"
    } else {
        ""
    };
    format!(
        r#"
fn assert_key_ok(raw: [u8], want: str) {{
    match std.json.key_str(raw) {{
        Ok(s) => assert s == want,
        Err(_) => assert false,
    }}
}}

fn assert_key_err(raw: [u8], want_at: u64) {{
    match std.json.key_str(raw) {{
        Ok(_) => assert false,
        Err(e) => assert e.at == want_at,
    }}
}}

{prefix}pub fn verify_keys() -> bool {{
    // Ground-truth Blood v0.0.27 results from probe.blood and probe2.blood.
    assert_key_ok(b"", "")
    assert_key_ok(b"\\uD83D\\uDE00", "\u{{1F600}}")
    assert_key_ok(b"\\uD800\\uDC00", "\u{{10000}}")
    assert_key_ok(b"\\uDBFF\\uDFFF", "\u{{10FFFF}}")
    assert_key_ok(b"\\uD800", "\u{{FFFD}}")
    assert_key_ok(b"\\uDBFF", "\u{{FFFD}}")
    assert_key_ok(b"\\uDC00", "\u{{FFFD}}")
    assert_key_ok(b"\\uDFFF", "\u{{FFFD}}")
    assert_key_ok(b"\\uD800a", "\u{{FFFD}}a")
    assert_key_ok(b"\\uD800\\n", "\u{{FFFD}}\n")
    assert_key_ok(b"\\uD800\\u0041", "\u{{FFFD}}A")
    assert_key_ok(b"\\uD800\\uD800", "\u{{FFFD}}\u{{FFFD}}")
    assert_key_ok(b"\\uD800\\uD83D\\uDE00", "\u{{FFFD}}\u{{1F600}}")
    assert_key_ok(b"\\uDC00\\uD83D\\uDE00", "\u{{FFFD}}\u{{1F600}}")
    assert_key_ok(b"\\uDC00\\uD800", "\u{{FFFD}}\u{{FFFD}}")
    assert_key_err(b"\\uD800\\uDC0", 6u64)
    assert_key_err(b"\\uD800\\uZZZZ", 6u64)
    assert_key_err(b"\\uD800\\x", 6u64)
    assert_key_ok(b"\\u0000", "\u{{0000}}")
    assert_key_ok(b"\\/", "/")
    assert_key_ok(b"\\\"\\\\\\/\\b\\f\\n\\r\\t", "\"\\/\u{{0008}}\u{{000C}}\n\r\t")
    assert_key_ok(b"\\\\uD800", "\\uD800")
    assert_key_ok(b"\\\\u0041", "\\u0041")
    assert_key_ok(b"\\\\\\uD83D\\uDE00", "\\\u{{1F600}}")
    assert_key_err(b"\\", 0u64)
    assert_key_err(b"\\u", 0u64)
    assert_key_err(b"\\u004", 0u64)
    assert_key_err(b"\\u004G", 0u64)
    assert_key_err(b"abc\\x", 3u64)
    assert_key_err([97u8, 0u8, 98u8], 1u64)
    assert_key_err([97u8, 34u8, 98u8], 1u64)
    assert_key_err([97u8, 31u8, 98u8], 1u64)
    assert_key_ok([97u8, 127u8, 98u8], "a\u{{007F}}b")
    assert_key_err([97u8, 0xFFu8, 98u8], 0u64)
    assert_key_err([92u8, 117u8, 48u8, 48u8, 52u8, 49u8, 0xFFu8], 6u64)
    assert_key_err([97u8, 92u8, 117u8, 68u8, 56u8, 48u8, 48u8, 0xFFu8], 7u64)
    assert_key_ok(b"\\u004A\\u00e9\\u20AC", "J\u{{00E9}}\u{{20AC}}")
    // 23-byte _BloodText inline/spill boundary with escapes and U+FFFD replacement.
    assert_key_ok(b"0123456789012345678901\\u00e9", "0123456789012345678901\u{{00E9}}")
    assert_key_ok(b"01234567890123456789\\uD800", "01234567890123456789\u{{FFFD}}")
    assert_key_ok(b"012345678901234567890\\uD800", "012345678901234567890\u{{FFFD}}")

    assert std.json.key_eq(b"\\uD83D\\uDE00", "\u{{1F600}}")
    assert std.json.key_eq(b"\\uD800", "\u{{FFFD}}")
    assert std.json.key_eq(b"\\uDC00", "\u{{FFFD}}")
    assert std.json.key_eq(b"\\uD800\\u0041", "\u{{FFFD}}A")
    assert std.json.key_eq(b"\\uD800\\uD83D\\uDE00", "\u{{FFFD}}\u{{1F600}}")
    assert std.json.key_eq(b"\\uDC00\\uD83D\\uDE00", "\u{{FFFD}}\u{{1F600}}")
    assert std.json.key_eq(b"\\uD800\\uD800\\uDC00", "\u{{FFFD}}\u{{10000}}")
    assert std.json.key_eq(b"\\uDC00\\uD800\\uDC00", "\u{{FFFD}}\u{{10000}}")
    assert !std.json.key_eq(b"\\uD800\\uDC0", "\u{{FFFD}}")
    assert std.json.key_eq(b"\\u0000", "\u{{0000}}")
    assert !std.json.key_eq([0u8], "\u{{0000}}")
    assert !std.json.key_eq([31u8], "\u{{001F}}")
    assert std.json.key_eq([127u8], "\u{{007F}}")
    assert std.json.key_eq(b"\\/", "/")
    assert std.json.key_eq(b"\\/\\u002f\\u002F", "///")
    assert std.json.key_eq(b"\\\\uD800", "\\uD800")
    assert !std.json.key_eq(b"\\", "")
    assert !std.json.key_eq(b"\\x", "")
    assert !std.json.key_eq([0xFFu8], "")
    assert !std.json.key_eq([92u8, 117u8, 48u8, 48u8, 52u8, 49u8, 0xFFu8], "A")
    assert !std.json.key_eq(b"ab", "a")
    assert !std.json.key_eq(b"a", "ab")
    assert !std.json.key_eq(b"\\uD800", "x")
    assert !std.json.key_eq(b"\\uD83D\\uDE00", "abc")

    // Long key (7200 escaped bytes -> 2400 decoded bytes) match, tail mismatch, and key_str parity.
    let lraw = std.bytes.Bytes.new()
    let lwant = std.bytes.Bytes.new()
    for _ in 0u64..600u64 {{
        lraw.push_str("\\uD83D\\uDE00")
        lwant.push_str("\u{{1F600}}")
    }}
    let lwant_s = lwant.into_str_lossy()
    assert std.json.key_eq(lraw.view_of(), lwant_s)
    assert_key_ok(lraw.view_of(), lwant_s)
    lraw.push_str("x")
    assert !std.json.key_eq(lraw.view_of(), lwant_s)
    true
}}

test "verify_keys" {{
    assert verify_keys()
}}

pub fn main() {{
    assert verify_keys()
}}
"#
    )
}

#[test]
fn json_keys_match_blood_v027_default_and_compact_text_across_engines() {
    let default_src = json_keys_blood_source(false);
    let m_def = blood::translate(&default_src, "keys_default.blood", false).expect("translate default");
    run_slime_all_engines("keys_default", &m_def.slime_source);

    // Compact-text mode (`_BloodText`) with non-budget wrapper so `verify_keys`'s
    // long-key allocation setup does not trip `@budget(max_heap_allocs: 0)`.
    let compact_src = r#"
struct TextCarrier { label: str }

@budget(max_heap_allocs: 0)
fn cmp_key(raw: [u8], want: str) -> bool {
    std.json.key_eq(raw, want)
}

fn check_key_ok(raw: [u8], want: str) {
    match std.json.key_str(raw) {
        Ok(s) => assert s == want,
        Err(_) => assert false,
    }
}

pub fn verify_compact() -> bool {
    assert cmp_key(b"\\uD800\\u0041", "\u{FFFD}A")
    assert cmp_key(b"\\uD83D\\uDE00", "\u{1F600}")
    assert !cmp_key(b"\\uD800\\uDC0", "\u{FFFD}")
    check_key_ok(b"0123456789012345678901\\u00e9", "0123456789012345678901\u{00E9}")
    check_key_ok(b"01234567890123456789\\uD800", "01234567890123456789\u{FFFD}")
    check_key_ok(b"012345678901234567890\\uD800", "012345678901234567890\u{FFFD}")
    let valid_23 = std.bytes.Bytes.new()
    valid_23.push_str("01234567890123456789012")
    assert valid_23.into_str_lossy() == "01234567890123456789012"
    let valid_24 = std.bytes.Bytes.new()
    valid_24.push_str("012345678901234567890123")
    assert valid_24.into_str_lossy() == "012345678901234567890123"
    let invalid_long = std.bytes.Bytes.new()
    invalid_long.push_str("01234567890123456789012")
    invalid_long.push_byte(0xFFu8)
    assert invalid_long.into_str_lossy() == "01234567890123456789012\u{FFFD}"
    true
}

test "verify_compact" {
    assert verify_compact()
}

pub fn main() {
    assert verify_compact()
}
"#;
    let m_cmp = blood::translate(compact_src, "keys_compact.blood", false).expect("translate compact");
    assert!(
        m_cmp
            .slime_source
            .contains("fn _blood_json_key_str(raw: [u8]) -> Result<_BloodText, _BloodJsonBad>"),
        "compact test must exercise _BloodText key_str"
    );
    run_slime_all_engines("keys_compact", &m_cmp.slime_source);
}

#[test]
fn json_streaming_signed_bytes_and_map_ownership_match_blood_v027_across_engines() {
    let src = r#"
struct Holder {
    entries: Map<str, i64>,
}

fn check_put(cap: u64, init_at: u64, s: str, want_at: u64, want_hex: str) {
    let buf = [0xAAu8; 16]
    let at = init_at
    std.json.put_str(mut buf[..cap], mut at, s)
    assert at == want_at
    assert std.enc.hex_str(buf[..16]) == want_hex
}

pub fn verify_streaming_and_maps() -> bool {
    // Bounded put_str capacity boundaries matching Blood v0.0.27.
    check_put(0u64, 0u64, "", 2u64, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
    check_put(1u64, 0u64, "", 2u64, "22aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
    check_put(2u64, 0u64, "", 2u64, "2222aaaaaaaaaaaaaaaaaaaaaaaaaaaa")
    check_put(4u64, 0u64, "\u{0000}", 8u64, "225c7530aaaaaaaaaaaaaaaaaaaaaaaa")
    check_put(8u64, 0u64, "\u{0000}", 8u64, "225c753030303022aaaaaaaaaaaaaaaa")
    check_put(4u64, 0u64, "\u{007F}", 3u64, "227f22aaaaaaaaaaaaaaaaaaaaaaaaaa")
    check_put(3u64, 0u64, "\u{1F600}", 6u64, "22f09faaaaaaaaaaaaaaaaaaaaaaaaaa")
    check_put(6u64, 0u64, "\u{1F600}", 6u64, "22f09f988022aaaaaaaaaaaaaaaaaaaa")
    check_put(6u64, 2u64, "a\nb", 8u64, "aaaa22615c6eaaaaaaaaaaaaaaaaaaaa")

    // Saturation at u64::MAX matches Blood v0.0.27.
    let empty = [0u8; 1]
    let sat_at = 18446744073709551614u64
    std.json.put_str(mut empty[..0u64], mut sat_at, "a")
    assert sat_at == 18446744073709551615u64

    // All 32 control bytes, quote, backslash, slash, DEL, and multi-byte UTF-8 incl. LS/PS.
    let all_ctrl = "\u{0000}\u{0001}\u{0002}\u{0003}\u{0004}\u{0005}\u{0006}\u{0007}\u{0008}\u{0009}\u{000A}\u{000B}\u{000C}\u{000D}\u{000E}\u{000F}\u{0010}\u{0011}\u{0012}\u{0013}\u{0014}\u{0015}\u{0016}\u{0017}\u{0018}\u{0019}\u{001A}\u{001B}\u{001C}\u{001D}\u{001E}\u{001F}\"\\/\u{007F}\u{00E9}\u{2028}\u{2029}\u{20AC}\u{1F600}"
    assert std.json.str_encoded_len(all_ctrl) == 195u64
    let out = std.bytes.Bytes.new()
    out.push_str("prefix:")
    std.json.push_str(mut out, all_ctrl)
    assert out.into_str_lossy() == "prefix:\"\\u0000\\u0001\\u0002\\u0003\\u0004\\u0005\\u0006\\u0007\\b\\t\\n\\u000b\\f\\r\\u000e\\u000f\\u0010\\u0011\\u0012\\u0013\\u0014\\u0015\\u0016\\u0017\\u0018\\u0019\\u001a\\u001b\\u001c\\u001d\\u001e\\u001f\\\"\\\\/\u{007F}\u{00E9}\u{2028}\u{2029}\u{20AC}\u{1F600}\""

    // Signed byte formatting through push_i64 including i8/i64 extremes.
    let vb = std.bytes.Bytes.new()
    vb.push_i64((-127i8 - 1i8).to_i64())
    vb.push_byte(44u8)
    vb.push_i64(127i8.to_i64())
    vb.push_byte(44u8)
    vb.push_i64(0i8.to_i64())
    vb.push_byte(44u8)
    vb.push_i64(-9223372036854775807i64 - 1i64)
    vb.push_byte(44u8)
    vb.push_i64(9223372036854775807i64)
    assert vb.into_str_lossy() == "-128,127,0,-9223372036854775808,9223372036854775807"

    // Owned Map<str, i64> key survives mutation of the source buffer.
    let holder = Holder { entries: Map.new() }
    let scratch = std.bytes.Bytes.new()
    scratch.push_str("ephemeral_key_1234567890")
    holder.entries.insert(scratch.into_str_lossy(), 77i64)
    let scratch2 = std.bytes.Bytes.new()
    scratch2.push_str("overwrite_buffer_contents")
    let _ = scratch2.into_str_lossy()
    assert holder.entries.contains("ephemeral_key_1234567890")
    assert holder.entries.contains_str("ephemeral_key_1234567890")
    assert holder.entries.contains_bytes(b"ephemeral_key_1234567890")
    assert !holder.entries.contains_bytes([0xFFu8])
    assert holder.entries.get("ephemeral_key_1234567890").unwrap() == 77i64
    let _ = holder.entries.remove("ephemeral_key_1234567890")
    assert !holder.entries.contains("ephemeral_key_1234567890")

    // Unsuffixed int literal on Map<u64, i64>.contains matches Blood v0.0.27.
    let mi: Map<u64, i64> = Map.new()
    mi.insert(1u64, 42i64)
    assert mi.contains(1)
    true
}

test "verify_streaming_and_maps" {
    assert verify_streaming_and_maps()
}

pub fn main() {
    assert verify_streaming_and_maps()
}
"#;
    let m = blood::translate(src, "stream_maps.blood", false).expect("translate stream_maps");
    run_slime_all_engines("stream_maps", &m.slime_source);
}

#[test]
fn bug_put_str_reorders_side_effects_vs_blood_v027() {
    let src = r#"
fn pick_cap(mut log: std.bytes.Bytes) -> u64 {
    log.push_byte(67u8)
    6u64
}

fn pick_str(mut log: std.bytes.Bytes) -> str {
    log.push_byte(83u8)
    "hi"
}

pub fn verify_order() -> bool {
    // Ground-truth Blood v0.0.27 (`probe3.blood`): evaluates out before s -> "CS".
    let log = std.bytes.Bytes.new()
    let buf = [0u8; 8]
    let at = 0u64
    std.json.put_str(mut buf[..pick_cap(mut log)], mut at, pick_str(mut log))
    assert log.into_str_lossy() == "CS"
    true
}

test "verify_order" {
    assert verify_order()
}

pub fn main() {
    assert verify_order()
}
"#;
    let m = blood::translate(src, "put_str_order.blood", false).expect("translate put_str_order");
    run_slime_all_engines("put_str_order", &m.slime_source);
}

#[test]
fn bug_map_contains_bytes_shadows_blood_key_local() {
    let src = r#"
pub fn verify_shadow() -> bool {
    // Ground-truth Blood v0.0.27 (`probe3.blood`): outer `_blood_key` must not be shadowed.
    let m0: Map<str, i64> = Map.new()
    m0.insert("alpha", 1i64)
    let m1: Map<str, i64> = Map.new()
    m1.insert("beta", 2i64)
    let maps = [m0, m1]
    let _blood_key = 1u64
    assert maps[_blood_key].contains_bytes(b"beta")
    true
}

test "verify_shadow" {
    assert verify_shadow()
}

pub fn main() {
    assert verify_shadow()
}
"#;
    let m = blood::translate(src, "contains_bytes_shadow.blood", false)
        .expect("translate contains_bytes_shadow");
    run_slime_all_engines("contains_bytes_shadow", &m.slime_source);
}

#[test]
fn bug_map_with_capacity_u64_not_converted_to_usize() {
    let src = r#"
pub fn verify_wc() -> bool {
    let m: Map<str, i64> = Map.with_capacity(4u64)
    m.insert("k", 1i64)
    assert m.contains("k")
    true
}

test "verify_wc" {
    assert verify_wc()
}

pub fn main() {
    assert verify_wc()
}
"#;
    let m = blood::translate(src, "map_wc.blood", false).expect("translate map_wc");
    run_slime_all_engines("map_wc", &m.slime_source);
}
