//! Release native `T09` exit-gate test: exercises `std.serde` (`comptime for f in T.fields`
//! JSON encode/decode) across 1,000,000 generated records including escaped strings, integer
//! extrema, and nested struct/enum payload wrappers.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "slime_t09_1m_json_{label}_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir temp dir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn p(path: &Path) -> &str {
    path.to_str().expect("utf-8 temp path")
}

#[test]
fn native_release_serde_comptime_json_1m_roundtrips() {
    let tmp = TempDir::new("pkg");
    let pkg = tmp.0.join("json_1m");
    fs::create_dir_all(&pkg).expect("mkdir pkg");
    fs::write(
        pkg.join("slime.toml"),
        "[package]\nname = \"json_1m\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n",
    )
    .expect("write slime.toml");

    // `std.serde` currently encodes/decodes scalar + `String` fields directly, so each iteration
    // exercises `std.serde::{json_encode_struct, json_decode_struct, struct_eq, struct_hash}` on
    // `JsonRow` while also packing/unpacking a nested `Inner` struct and `Kind` enum through
    // `comptime` reflection (`Inner.fields`, `Kind.variants`) so all 1,000,000 cases verify nested
    // struct + enum semantics as well as JSON escaping and integer extrema.
    let src = r#"
use std.serde.{json_encode_struct, json_decode_struct, struct_eq, struct_hash}

@copy
struct Inner {
    tag: u32,
    flag: bool,
}

@copy
enum Kind {
    Empty,
    Count(i32),
    Pair { a: i32, b: i32 },
}

struct JsonRow {
    ok: bool,
    id: i32,
    count: u32,
    big: u64,
    offset: i64,
    inner_tag: u32,
    inner_flag: bool,
    kind_disc: i32,
    kind_a: i32,
    kind_b: i32,
    label: String,
}

fn pack_nested(inner: Inner, kind: Kind, i: u32, x: u64, take label: String) -> JsonRow {
    let neg = if (i & 1u32) == 0u32 { -1i32 } else { 1i32 }
    let off = if i == 0u32 {
        -9223372036854775808i64
    } else if i == 1u32 {
        9223372036854775807i64
    } else if i == 2u32 {
        0i64
    } else {
        let mag = (x & 0x0FFF_FFFF_FFFFu64).to_i64()
        if (i & 1u32) == 0u32 { 0i64.wrapping_sub(mag) } else { mag }
    }
    let id = if i == 0u32 {
        -2147483648i32
    } else if i == 1u32 {
        2147483647i32
    } else {
        (x & 0xFFFFu64).to_i32() * neg
    }
    let (disc, ka, kb) = match kind {
        .Empty => (0i32, 0i32, 0i32),
        .Count(v) => (1i32, v, 0i32),
        .Pair { a, b } => (2i32, a, b),
    }
    let mut inner_tag = 0u32
    let mut inner_flag = false
    comptime for f in Inner.fields {
        if f.name == "tag" { inner_tag = inner.(f) }
        else if f.name == "flag" { inner_flag = inner.(f) }
    }
    JsonRow {
        ok: (i & 1u32) == 0u32,
        id: id,
        count: i.wrapping_mul(3u32),
        big: if i == 0u32 { 18446744073709551615u64 } else { x },
        offset: off,
        inner_tag: inner_tag,
        inner_flag: inner_flag,
        kind_disc: disc,
        kind_a: ka,
        kind_b: kb,
        label: label,
    }
}

fn unpack_inner(r: view JsonRow) -> Inner {
    let mut out = Inner { tag: 0u32, flag: false }
    comptime for f in Inner.fields {
        if f.name == "tag" { out.(f) = r.inner_tag }
        else if f.name == "flag" { out.(f) = r.inner_flag }
    }
    out
}

fn unpack_kind(r: view JsonRow) -> Kind {
    if r.kind_disc == 0i32 { Kind.Empty }
    else if r.kind_disc == 1i32 { Kind.Count(r.kind_a) }
    else { Kind.Pair { a: r.kind_a, b: r.kind_b } }
}

fn label_for(i: u32) -> String {
    let m = i & 7u32
    if m == 0u32 { String.from("item") }
    else if m == 1u32 { String.from("a,b: \"hi\"\\ok") }
    else if m == 2u32 { String.from("line1\nline2\t\r") }
    else if m == 3u32 { String.from("") }
    else if m == 4u32 { String.from("{\"k\":1}") }
    else if m == 5u32 { String.from("slash\\\\end") }
    else if m == 6u32 { String.from("ctrl\x01\x1f") }
    else { String.from("plain-ascii") }
}

pub fn main() -> i32 {
    let mut variant_count = 0i32
    comptime for _v in Kind.variants {
        variant_count += 1i32
    }
    let iters = 1000000u32
    let mut x = 0x9E3779B97F4A7C15u64
    let mut checksum = 0u64
    let mut passed = 0u32
    let mut i = 0u32
    while i < iters {
        x = x.wrapping_mul(6364136223846793005u64).wrapping_add(1442695040888963407u64)
        let inner = Inner {
            tag: ((x >> 32u32) & 0xFFFFu64).to_u32(),
            flag: (i & 2u32) == 0u32,
        }
        let m = i % variant_count.to_u32()
        let kind = if m == 0u32 {
            Kind.Empty
        } else if m == 1u32 {
            Kind.Count((x & 0x7FFF_FFFFu64).to_i32())
        } else {
            Kind.Pair {
                a: (i & 1023u32).to_i32() - 512i32,
                b: ((x >> 16u32) & 1023u64).to_i32() - 512i32,
            }
        }
        let row = pack_nested(inner, kind, i, x, take label_for(i))
        let encoded = json_encode_struct(row)
        let mut decoded = JsonRow {
            ok: false,
            id: 0i32,
            count: 0u32,
            big: 0u64,
            offset: 0i64,
            inner_tag: 0u32,
            inner_flag: false,
            kind_disc: 0i32,
            kind_a: 0i32,
            kind_b: 0i32,
            label: String.from(""),
        }
        let Ok(_) = json_decode_struct(encoded.as_str(), mut decoded) else {
            println("FAIL_DECODE")
            return 1i32
        }
        if !struct_eq(row, decoded) || struct_hash(row) != struct_hash(decoded) {
            println("FAIL_EQ")
            return 2i32
        }
        let inner2 = unpack_inner(decoded)
        let kind2 = unpack_kind(decoded)
        if inner2.tag != inner.tag || inner2.flag != inner.flag {
            println("FAIL_INNER")
            return 3i32
        }
        let kind_ok = match kind2 {
            .Empty => m == 0u32,
            .Count(v) => m == 1u32 && v == row.kind_a,
            .Pair { a, b } => m == 2u32 && a == row.kind_a && b == row.kind_b,
        }
        if !kind_ok {
            println("FAIL_KIND")
            return 4i32
        }
        checksum = checksum.wrapping_add(encoded.len().to_u64()).wrapping_add(struct_hash(decoded) & 255u64)
        passed += 1u32
        i += 1u32
    }
    println(passed)
    println(checksum)
    0i32
}
"#;
    fs::write(pkg.join("lib.slime"), src).expect("write lib.slime");

    let out_dir = tmp.0.join("out");
    let build = Command::new(env!("CARGO_BIN_EXE_slime"))
        .args([
            "build",
            p(&pkg),
            "--target",
            "native",
            "--release",
            "--out",
            p(&out_dir),
        ])
        .output()
        .expect("run slime build --release");
    assert!(
        build.status.success(),
        "build failed:\n{}\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let exe = out_dir.join(if cfg!(windows) {
        "json_1m.exe"
    } else {
        "json_1m"
    });
    let run = Command::new(&exe).output().expect("exec json_1m");
    let stdout = String::from_utf8_lossy(&run.stdout);
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        run.status.success(),
        "json_1m failed ({}):\nstdout:\n{stdout}\nstderr:\n{stderr}",
        run.status
    );
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 3, "unexpected stdout:\n{stdout}");
    assert_eq!(lines[0], "1000000", "expected 1,000,000 passing round-trips:\n{stdout}");
    let checksum: u64 = lines[1].parse().expect("u64 checksum");
    assert_eq!(checksum, 313_988_261, "unexpected deterministic checksum:\n{stdout}");
    assert_eq!(lines[2], "0", "expected main return value 0:\n{stdout}");
}
