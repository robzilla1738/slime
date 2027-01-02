//! Independent blind adversarial tests for `helium2-z02-blood` (written before reading
//! `z02_helium2_blood_{jwt,log_kv,math}.rs`). Exercises crypto/HMAC/SHA-384 boundaries, strict
//! RFC 4648 base64/base64url, XXH64 streaming, RFC 3339 leap/epoch/i64::MIN dates, color parsing,
//! JSON pull/escaping edge cases, custom `crypto.Crypto` layer dispatch, `linear struct` lowering,
//! and aliased `std.json.Pull.read_str_bytes`.

use slime_port::{port_package, PortOptions, SourceLang};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn slime_bin() -> PathBuf {
    if let Ok(p) = std::env::var("SLIME_BIN") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return pb;
        }
    }
    let exe = std::env::current_exe().expect("current_exe");
    let cand = exe.parent().and_then(Path::parent).expect("target dir").join("slime");
    assert!(cand.is_file(), "set SLIME_BIN to a built slime binary");
    cand
}

fn port_and_run(
    name: &str,
    package_blood: &str,
    lib_blood: &str,
) -> (slime_port::PortPackageReport, String, std::process::Output) {
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("rev_beta_blood_{name}"));
    let _ = fs::remove_dir_all(&base);
    let src = base.join("src");
    let out = base.join("out");
    fs::create_dir_all(&src).expect("create src");
    fs::write(src.join("package.blood"), package_blood).expect("write package.blood");
    fs::write(src.join("lib.blood"), lib_blood).expect("write lib.blood");

    let rep = port_package(SourceLang::Blood, &src, &out, &PortOptions::default())
        .unwrap_or_else(|e| panic!("{name}: port_package failed: {e}"));
    let emitted = fs::read_to_string(out.join("src/lib.slime")).expect("read emitted lib.slime");

    let run = Command::new(slime_bin())
        .args(["test", &out.join("src/lib.slime").to_string_lossy(), "--backend", "vm", "--no-record"])
        .output()
        .expect("spawn slime test");
    (rep, emitted, run)
}

fn port_only(name: &str, package_blood: &str, lib_blood: &str) -> (slime_port::PortPackageReport, String) {
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("rev_beta_blood_{name}"));
    let _ = fs::remove_dir_all(&base);
    let src = base.join("src");
    let out = base.join("out");
    fs::create_dir_all(&src).expect("create src");
    fs::write(src.join("package.blood"), package_blood).expect("write package.blood");
    fs::write(src.join("lib.blood"), lib_blood).expect("write lib.blood");
    let rep = port_package(SourceLang::Blood, &src, &out, &PortOptions::default())
        .unwrap_or_else(|e| panic!("{name}: port_package failed: {e}"));
    let emitted = fs::read_to_string(out.join("src/lib.slime")).expect("read emitted lib.slime");
    (rep, emitted)
}

const PKG_BASIC: &str = "package rev_beta_blind {\n    version: \"0.1.0\",\n    roots: [\"lib.blood\"],\n}\n";

#[test]
fn blind_sha384_hmac_long_key_and_strict_base64() {
    let lib = r#"
namespace rev_beta_crypto_b64;

test "hmac long key (>128B) exercises SHA-256/384/512 multi-block key hashing" {
    let key131: [u8; 131] = [0xAAu8; 131]
    let msg = "Test Using Larger Than Block-Size Key - Hash Key First"
    let h256 = std.crypto.hmac_sha256(key131[0..131], msg)
    assert std.enc.hex_str(h256) == "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
    let h384 = std.crypto.hmac_sha384(key131[0..131], msg)
    assert std.enc.hex_str(h384) == "4ece084485813e9088d2c63a041bc5b44f9ef1012a2b588f3cd11f05033ac4c60c2ef6ab4030fe8296248df163f44952"
    let h512 = std.crypto.hmac_sha512(key131[0..131], msg)
    assert std.enc.hex_str(h512) == "80b24263c7c1a3ebb71493c1dd7be8b49b46d1f41b4aeec1121b013783f8f3526b56d037e05f2598bd0fd2215d6a1e5295e64f73f63f0aec8b915a985d786598"
}

test "strict RFC 4648 base64 and base64url variants" {
    let sample3: [u8; 3] = [0xfbu8, 0xffu8, 0xfeu8]
    let sample2: [u8; 2] = [0xfbu8, 0xffu8]
    let sample1: [u8; 1] = [0xfbu8]

    assert std.enc.base64_str(sample3[0..3], .Std) == "+//+"
    assert std.enc.base64_str(sample3[0..3], .Url) == "-__-"
    assert std.enc.base64_str(sample2[0..2], .Std) == "+/8="
    assert std.enc.base64_str(sample2[0..2], .StdNoPad) == "+/8"
    assert std.enc.base64_str(sample2[0..2], .Url) == "-_8="
    assert std.enc.base64_str(sample2[0..2], .UrlNoPad) == "-_8"
    assert std.enc.base64_str(sample1[0..1], .Std) == "+w=="
    assert std.enc.base64_str(sample1[0..1], .UrlNoPad) == "-w"

    let dst: [u8; 16] = [0u8; 16]
    // Reject len % 4 == 1
    assert (try std.enc.base64_decode_into(b"A", .StdNoPad, mut dst[0..16])).is_err()
    assert (try std.enc.base64_decode_into(b"A", .Std, mut dst[0..16])).is_err()
    // Reject bad padding forms
    assert (try std.enc.base64_decode_into(b"A===", .Std, mut dst[0..16])).is_err()
    assert (try std.enc.base64_decode_into(b"====", .Std, mut dst[0..16])).is_err()
    assert (try std.enc.base64_decode_into(b"AA=A", .Std, mut dst[0..16])).is_err()
    assert (try std.enc.base64_decode_into(b"AAA", .Std, mut dst[0..16])).is_err()
    assert (try std.enc.base64_decode_into(b"AA==", .StdNoPad, mut dst[0..16])).is_err()
    // Reject non-canonical trailing pad bits (RFC 4648 §3.5)
    assert (try std.enc.base64_decode_into(b"AB==", .Std, mut dst[0..16])).is_err()
    assert (try std.enc.base64_decode_into(b"AAB=", .Std, mut dst[0..16])).is_err()
    assert (try std.enc.base64_decode_into(b"AB", .UrlNoPad, mut dst[0..16])).is_err()
    assert (try std.enc.base64_decode_into(b"AAB", .UrlNoPad, mut dst[0..16])).is_err()
    // Reject wrong alphabet
    assert (try std.enc.base64_decode_into(b"+/8=", .Url, mut dst[0..16])).is_err()
    assert (try std.enc.base64_decode_into(b"-_8=", .Std, mut dst[0..16])).is_err()
    // Reject too-short dst
    let tiny: [u8; 2] = [0u8; 2]
    assert (try std.enc.base64_decode_into(b"AAAA", .Std, mut tiny[0..2])).is_err()
    assert (try std.enc.base64_encode_into(sample3[0..3], .Std, mut tiny[0..2])).is_err()
    // Preserve existing Vec output on decode error
    let out: Vec<u8> = Vec.with_capacity(0u64)
    out.push(42u8)
    assert (try std.enc.base64_decode(b"AB==", .Std, mut out)).is_err()
    assert out.len() == 1u64 && out[0] == 42u8
    // Canonical valid decode appends
    let n = std.enc.base64_decode(b"-__-", .UrlNoPad, mut out)?
    assert n == 3u64
    assert out.len() == 4u64 && out[1] == 0xfbu8 && out[2] == 0xffu8 && out[3] == 0xfeu8
}
"#;
    let (rep, emitted, run) = port_and_run("crypto_b64", PKG_BASIC, lib);
    assert_eq!(rep.parse_errors, 0, "parse errors");
    assert!(rep.diag_counts.is_empty(), "diags: {:?}", rep.diag_counts);
    assert!(
        run.status.success(),
        "stdout:\n{}\nstderr:\n{}\nemitted:\n{emitted}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn blind_xxh64_rfc3339_hex_and_color_edge_cases() {
    let lib = r##"
namespace rev_beta_xxh_time_color;

test "xxh64 one-shot and arbitrary-split streaming" {
    assert std.hash.xxh64(b"", 0u64) == 0xef46db3751d8e999u64
    assert std.hash.xxh64(b"", 0x9E3779B185EBCA87u64) == 0x6ec6d05f61c7e7a7u64
    assert std.hash.xxh64(b"a", 0u64) == 0xd24ec4f1a98c6e5bu64
    assert std.hash.xxh64(b"abc", 0u64) == 0x44bc2cf5ad770999u64
    assert std.hash.xxh64(b"abcd", 0u64) == 0xde0327b0d25d92ccu64
    assert std.hash.xxh64(b"abcdefg", 0u64) == 0x1860940e2902822du64
    assert std.hash.xxh64(b"abcdefgh", 0u64) == 0x3ad351775b4634b7u64

    let data100: Vec<u8> = Vec.with_capacity(100u64)
    for i in 0u64..100u64 {
        data100.push(((i * 37u64 + 13u64) & 255u64).to_u8())
    }
    let want = 0xcb41970ba87c3924u64
    let seed = 0xDEADBEEFCAFEBABEu64
    assert std.hash.xxh64(data100.view_of(), seed) == want

    // Stream with awkward chunk boundaries crossing 32B stripes (1, 13, 31, 32, 23)
    let s = std.hash.Xxh64.new(seed)
    s.update(data100[0..1])
    s.update(data100[1..14])
    s.update(data100[14..45])
    s.update(data100[45..77])
    s.update(data100[77..100])
    assert s.finish() == want
}

test "rfc3339 epoch, negative subsecond, leap century, and i64::MIN" {
    assert std.time.format_rfc3339(std.time.Timestamp { ns: 0i64 }) == "1970-01-01T00:00:00Z"
    assert std.time.format_rfc3339(std.time.Timestamp { ns: -1i64 }) == "1969-12-31T23:59:59.999999999Z"
    assert std.time.format_rfc3339(std.time.Timestamp { ns: -1_000_000_001i64 }) == "1969-12-31T23:59:58.999999999Z"
    assert std.time.format_rfc3339(std.time.Timestamp { ns: -2203977600_000_000_000i64 }) == "1900-02-28T00:00:00Z"
    assert std.time.format_rfc3339(std.time.Timestamp { ns: -2203891200_000_000_000i64 }) == "1900-03-01T00:00:00Z"
    assert std.time.format_rfc3339(std.time.Timestamp { ns: 951827696_000_000_000i64 }) == "2000-02-29T12:34:56Z"
    assert std.time.format_rfc3339(std.time.Timestamp { ns: 1709251199_000_000_000i64 }) == "2024-02-29T23:59:59Z"
    assert std.time.format_rfc3339(std.time.Timestamp { ns: 4107456000_000_000_000i64 }) == "2100-02-28T00:00:00Z"
    assert std.time.format_rfc3339(std.time.Timestamp { ns: 4107542400_000_000_000i64 }) == "2100-03-01T00:00:00Z"
    assert std.time.format_rfc3339(std.time.Timestamp { ns: 500_000_000i64 }) == "1970-01-01T00:00:00.5Z"
    assert std.time.format_rfc3339(std.time.Timestamp { ns: -9223372036854775807i64 - 1i64 }) == "1677-09-21T00:12:43.145224192Z"
}

test "hex formatting width edge cases" {
    let out = std.bytes.Bytes.new()
    out.push_hex(0u64, 0u64, std.enc.Case.Lower)
    assert out.to_str()? == "0"
    let out2 = std.bytes.Bytes.new()
    out2.push_hex(0xabu64, 4u64, std.enc.Case.Upper)
    assert out2.to_str()? == "00AB"
    let out3 = std.bytes.Bytes.new()
    out3.push_hex(0x123456789abcdef0u64, 20u64, std.enc.Case.Lower)
    assert out3.to_str()? == "123456789abcdef0"
}

test "color parser hex, rgb, rgba, none, clamping, and named lookup" {
    assert color.parse_hex("#f0a") == .Some(0xff00aaffu32)
    assert color.parse_hex("#f0a8") == .Some(0xff00aa88u32)
    assert color.parse_hex("#123456") == .Some(0x123456ffu32)
    assert color.parse_hex("#12345678") == .Some(0x12345678u32)
    assert color.parse_hex("#12345") == .None
    assert color.parse_hex("#ggg") == .None
    assert color.parse_hex("#fff ") == .None

    assert color.parse_rgb("rgb(255, 0, 128)") == .Some(0xff0080ffu32)
    assert color.parse_rgb("rgba(100%, 0%, 50%, 50%)") == .Some(0xff008080u32)
    assert color.parse_rgb("rgb(none 128 255 / none)") == .Some(0x0080ff00u32)
    assert color.parse_rgb("rgb(255 0 0 / 150%)") == .Some(0xff0000ffu32)
    assert color.parse_rgb("rgb(-10, 300, 0.5)") == .Some(0x00ff01ffu32)
    // Reject mixed legacy/modern syntax and invalid floats
    assert color.parse_rgb("rgb(none, 0, 0)") == .None
    assert color.parse_rgb("rgb(10, 20, 30 / 0.5)") == .None
    assert color.parse_rgb("rgb(10 20 30, 0.5)") == .None
    assert color.parse_rgb("rgb(1e500 0 0)") == .None
    assert color.parse_rgb("rgb(1, 2, 3)x") == .None

    assert color.lookup_named("ReBeCcApUrPlE") == .Some(0x663399ffu32)
    assert color.lookup_named("AQUA") == color.lookup_named("cyan")
    assert color.lookup_named("grey") == color.lookup_named("gray")
    assert color.lookup_named("notacolor") == .None

    // Vertical tab (0x0b) trimmed, NUL (0x00) preserved
    let vt: [u8; 5] = [0x0bu8, 65u8, 0u8, 12u8, 13u8]
    let trimmed = std.bytes.trim_ascii(vt[0..5])
    assert trimmed.len() == 2u64 && trimmed[0] == 65u8 && trimmed[1] == 0u8
}
"##;
    let (rep, emitted, run) = port_and_run("xxh_time_color", PKG_BASIC, lib);
    assert_eq!(rep.parse_errors, 0, "parse errors");
    assert!(rep.diag_counts.is_empty(), "diags: {:?}", rep.diag_counts);
    assert!(
        run.status.success(),
        "stdout:\n{}\nstderr:\n{}\nemitted:\n{emitted}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn blind_custom_crypto_layer_must_not_silently_run_unaudited() {
    let lib = r#"
namespace rev_beta_crypto_layer;

priv layer GuardedCrypto: crypto.Crypto {
    fn hmac_sha256(key: [u8], data: [u8]) -> [u8; 32] fails { crypto.Error } {
        if key.len() < 32u64 {
            fail crypto.Error.InvalidKey
        }
        return [0u8; 32]
    }
    fn ed25519_verify(pk: [u8; 32], msg: [u8], sig: [u8; 64]) -> bool {
        if msg.len() == 0u64 { return false }
        false
    }
}

priv fn call_hmac(key: [u8], data: [u8]) -> [u8; 32] needs { crypto.Crypto } fails { crypto.Error } {
    crypto.Crypto.hmac_sha256(key, data)
}

priv fn call_verify(pk: [u8; 32], msg: [u8], sig: [u8; 64]) -> bool needs { crypto.Crypto } {
    crypto.Crypto.ed25519_verify(pk, msg, sig)
}

test "custom crypto.Crypto layer enforces its own body or fails closed" {
    let key: [u8; 5] = [1u8, 2u8, 3u8, 4u8, 5u8]
    let msg: [u8; 3] = [9u8, 8u8, 7u8]
    let pk: [u8; 32] = [0u8; 32]
    let sig: [u8; 64] = [0u8; 64]
    provide { GuardedCrypto } {
        assert (try call_hmac(key[0..5], msg[0..3])).is_err()
        assert !call_verify(pk, msg[0..3], sig)
    }
}
"#;
    let (rep, emitted, run) = port_and_run("custom_crypto_layer", PKG_BASIC, lib);
    assert_eq!(rep.parse_errors, 0, "parse errors in blind test");
    assert!(!emitted.is_empty(), "empty emitted Slime");
    // Either emit an honest diagnostic refusing non-trivial custom layer bodies,
    // OR faithfully execute the layer's body so the test passes. Silently executing
    // `.Unaudited` real crypto with `diag_counts == {}` is a soundness defect.
    if rep.diag_counts.is_empty() {
        assert!(
            run.status.success(),
            "custom crypto.Crypto layer silently fell back to Unaudited!\nstdout:\n{}\nstderr:\n{}\nemitted:\n{emitted}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
    }
}

#[test]
fn blind_json_push_escape_byte_with_honors_case_flag() {
    let lib = r#"
namespace rev_beta_json_escape;

test "push_escape_byte_with honors lower=false for uppercase hex" {
    let lo = std.bytes.Bytes.new()
    std.json.push_escape_byte_with(mut lo, 0x1fu8, true)
    assert lo.to_str()? == "\\u001f"

    let hi = std.bytes.Bytes.new()
    std.json.push_escape_byte_with(mut hi, 0x1fu8, false)
    assert hi.to_str()? == "\\u001F"
}
"#;
    let (rep, emitted, run) = port_and_run("json_escape_case", PKG_BASIC, lib);
    assert_eq!(rep.parse_errors, 0, "parse errors");
    assert!(rep.diag_counts.is_empty(), "diags: {:?}", rep.diag_counts);
    assert!(
        run.status.success(),
        "push_escape_byte_with ignored lower=false!\nstdout:\n{}\nstderr:\n{}\nemitted:\n{emitted}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn blind_linear_struct_must_not_be_auto_marked_copy() {
    let lib = r#"
namespace rev_beta_linear;

pub linear struct Lease {
    pub id: u64,
}
"#;
    let (rep, emitted) = port_only("linear_struct", PKG_BASIC, lib);
    assert_eq!(rep.parse_errors, 0, "parse errors");
    assert!(rep.diag_counts.is_empty(), "diags: {:?}", rep.diag_counts);
    assert!(
        !emitted.contains("@copy\npub struct Lease"),
        "linear struct Lease was auto-annotated @copy!\nemitted:\n{emitted}"
    );
}

#[test]
fn blind_json_pull_surrogates_and_nested_control_rejection() {
    let lib = r#"
namespace rev_beta_json_pull;

test "json pull rejects lone surrogate and control chars, replaces when configured" {
    let p = std.json.Pull.with_surrogates(b"\"\\uD800\"", .Reject)
    assert (try p.read_str()).is_err()

    let p2 = std.json.Pull.with_surrogates(b"\"\\uD800\"", .Replace)
    let replaced = p2.read_str()?
    assert replaced.len() == 3u64
    assert replaced.byte(0u64) == 0xefu8
    assert replaced.byte(1u64) == 0xbfu8
    assert replaced.byte(2u64) == 0xbdu8

    let ctrl: [u8; 3] = [34u8, 1u8, 34u8]
    let p3 = std.json.Pull.with_surrogates(ctrl[0..3], .Reject)
    assert (try p3.read_str()).is_err()

    let p4 = std.json.Pull.with_surrogates(b"1e400", .Reject)
    assert (try p4.read_f64()).is_err()
}
"#;
    let (rep, emitted, run) = port_and_run("json_pull_edge", PKG_BASIC, lib);
    assert_eq!(rep.parse_errors, 0, "parse errors");
    assert!(rep.diag_counts.is_empty(), "diags: {:?}", rep.diag_counts);
    assert!(
        run.status.success(),
        "stdout:\n{}\nstderr:\n{}\nemitted:\n{emitted}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn blind_json_pull_aliased_read_str_bytes_does_not_reference_phantom_raw() {
    let lib = r#"
namespace rev_beta_json_alias;

fn read_via_alias(data: [u8]) -> u64 fails { std.json.Bad } {
    let p = std.json.Pull.with_surrogates(data, .Reject)
    let q = p
    let scratch: Vec<u8> = Vec.with_capacity(0u64)
    let sb = q.read_str_bytes(mut scratch)?
    sb.len()
}
"#;
    let (rep, emitted) = port_only("json_pull_alias", PKG_BASIC, lib);
    assert_eq!(rep.parse_errors, 0, "parse errors");
    assert!(
        !emitted.contains("read_str_bytes_len(raw,"),
        "aliased Pull fell back to hardcoded identifier `raw`!\ndiags: {:?}\nemitted:\n{emitted}",
        rep.diag_counts
    );
}
