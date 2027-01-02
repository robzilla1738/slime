//! Tests for `log` and `kv` Blood translation features: `std.log` layout sizes verified against
//! Blood v0.0.27 (`Option<SpanId>=8`, `SpanTracker.Meta=56`), `..=` in `for..else` expressions,
//! negative literal patterns, `layer` bodies with leading `let`/`defer` setup statements,
//! `std.sys.io(.Other { code: std.os.EIO }, ...)`, and `verify.Spec.try_linearizable` named args.

use std::path::PathBuf;
use std::process::Command;

use slime_port::blood;

fn slime_bin() -> PathBuf {
    if let Ok(path) = std::env::var("SLIME_BIN") {
        let p = PathBuf::from(path);
        if p.is_file() {
            return p;
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/slime")
}

#[test]
fn log_meta_layout_inclusive_for_else_and_negative_pattern() {
    let src = r#"
namespace h2_log_core;

@derive(Copy)
pub struct Meta {
    pub ctx: std.log.SpanContext,
    pub parent_id: Option<std.log.SpanId>,
    pub parent_is_remote: bool = false,
    pub start_ns: u64,
}

priv fn has_double_bs(path: str, start: u64, end: u64) -> bool {
    for u in start..=end {
        if path.byte(u) == 92u8 && path.byte(u - 1u64) == 92u8 { break true }
    } else { false }
}

priv fn is_neg_seven(v: std.log.Value) -> bool {
    match v {
        .Int(-7) => true,
        _ => false,
    }
}

test "log layout, inclusive for-else, negative literal pattern, and IoError" {
    assert std.mem.size_of<std.log.TraceId>() == 16
    assert std.mem.size_of<std.log.SpanId>() == 8
    assert std.mem.size_of<Option<std.log.SpanId>>() == 8
    assert std.mem.size_of<std.log.SpanContext>() == 32
    assert std.mem.size_of<Meta>() == 56
    assert has_double_bs("a\\\\b", 1u64, 2u64)
    assert !has_double_bs("a/b/c", 1u64, 3u64)
    assert is_neg_seven(std.log.Value.Int(-7i64))
    assert !is_neg_seven(std.log.Value.Int(7i64))
    let err = std.sys.io(.Other { code: std.os.EIO }, "write")
    assert err.kind == .Other { code: std.os.EIO }
}
"#;
    let dir = std::env::temp_dir().join(format!("slime_h2_blood_log_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let out_path = dir.join("main.slime");

    let ported = blood::translate(src, "main.blood", false).expect("translate log test");
    assert!(
        ported.diagnostics.is_empty(),
        "unexpected diagnostics: {:?}\n{}",
        ported.diagnostics,
        ported.slime_source
    );
    std::fs::write(&out_path, &ported.slime_source).expect("write");

    let bin = slime_bin();
    assert!(bin.is_file(), "SLIME_BIN missing at {}", bin.display());
    let run = Command::new(&bin)
        .args(["test", "--backend", "vm", out_path.to_str().expect("utf8")])
        .output()
        .expect("run slime test");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        run.status.success(),
        "stderr:\n{}\nstdout:\n{}\nslime:\n{}",
        String::from_utf8_lossy(&run.stderr),
        String::from_utf8_lossy(&run.stdout),
        ported.slime_source
    );
}

#[test]
fn layer_setup_statements_and_try_linearizable_named_arg_parse_cleanly() {
    let src = r#"
namespace h2_kv_layer;

priv layer ProbeLayer(seed: u64): CustomCap {
    let initial: u64 = seed
    defer { let _ = initial }
    fn read_seed() -> u64 { initial }
    ..
}

priv fn check_lin(spec: u64, calls: u64) -> u64 {
    spec.try_linearizable(calls, name: "kv_simnet_nemesis")
}
"#;
    let parsed = blood::translate(src, "main.blood", false).expect("translate layer setup + named arg");
    assert!(
        !parsed.slime_source.contains("{ name:"),
        "named arg was not lowered:\n{}",
        parsed.slime_source
    );
    assert!(
        parsed.slime_source.contains("try_linearizable(take calls, \"kv_simnet_nemesis\")"),
        "expected lowered try_linearizable call:\n{}",
        parsed.slime_source
    );
}

#[test]
fn rfc3339_xxh64_json_bytes_hex_and_ascii_eq_match_blood_v027() {
    let src = r#"
namespace h2_log_kv_std;

test "RFC 3339, XXH64 one-shot & streaming, JSON byte escape, hex, and ascii eq" {
    assert std.time.format_rfc3339(std.time.Timestamp { ns: 1_000_000_000i64 }) == "1970-01-01T00:00:01Z"
    assert std.time.format_rfc3339(std.time.Timestamp { ns: 1_000_000_500i64 }) == "1970-01-01T00:00:01.0000005Z"
    assert std.time.format_rfc3339(std.time.Timestamp { ns: -1i64 }) == "1969-12-31T23:59:59.999999999Z"

    assert std.hash.xxh64(b"", 0u64) == 0xef46db3751d8e999u64
    assert std.hash.xxh64(b"abc", 0u64) == 0x44bc2cf5ad770999u64
    let h = std.hash.Xxh64.new(0u64)
    h.update(b"a")
    h.update(b"bc")
    assert h.finish() == 0x44bc2cf5ad770999u64

    let long_bytes = std.text.into_bytes("0123456789abcdef0123456789abcdefXYZ")
    let hs = std.hash.Xxh64.new(42u64)
    hs.update(long_bytes[0..17])
    hs.update(long_bytes[17..35])
    assert hs.finish() == std.hash.xxh64(long_bytes.view_of(), 42u64)

    let out = std.bytes.Bytes.new()
    std.json.push_str_bytes(mut out, b"a\"b\x00\x1f")
    std.json.push_escape_byte_with(mut out, 0x1bu8, true)
    assert out.to_str()? == "\"a\\\"b\\u0000\\u001f\"\\u001b"

    let hx = std.bytes.Bytes.new()
    hx.push_hex(0x00ab_cdefu64, 8u64, std.enc.Case.Lower)
    hx.push_hex(0x1au64, 4u64, std.enc.Case.Upper)
    assert hx.to_str()? == "00abcdef001A"

    assert std.text.eq_ignore_ascii_case(b"Info", b"INFO")
    assert !std.text.eq_ignore_ascii_case(b"Info", b"warn")
    assert std.bytes.cmp(b"a", b"b") == std.Ordering.Less
}
"#;
    let dir = std::env::temp_dir().join(format!("slime_h2_blood_std_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let out_path = dir.join("main.slime");

    let ported = blood::translate(src, "main.blood", false).expect("translate std test");
    assert!(
        ported.diagnostics.is_empty(),
        "unexpected diagnostics: {:?}\n{}",
        ported.diagnostics,
        ported.slime_source
    );
    std::fs::write(&out_path, &ported.slime_source).expect("write");

    let bin = slime_bin();
    assert!(bin.is_file(), "SLIME_BIN missing at {}", bin.display());
    let run = Command::new(&bin)
        .args(["test", "--backend", "vm", out_path.to_str().expect("utf8")])
        .output()
        .expect("run slime test");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        run.status.success(),
        "stderr:\n{}\nstdout:\n{}\nslime:\n{}",
        String::from_utf8_lossy(&run.stderr),
        String::from_utf8_lossy(&run.stdout),
        ported.slime_source
    );
}
