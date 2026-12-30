//! Proof-first baseline controls and failing gap tests for L10
//! (Standardize streaming and data exchange).

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::SystemTime;

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let nonce = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("unix time")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "slime-l10-proof-{label}-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn write(&self, rel: &str, content: &str) -> PathBuf {
        let path = self.0.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(&path, content).expect("write file");
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run_slime(src: &str, label: &str) -> std::process::Output {
    let tmp = TempDir::new(label);
    let pkg = tmp.0.join("proj");
    tmp.write(
        "proj/slime.toml",
        "[package]\nname = \"proj\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n\n[[bin]]\nname = \"proj\"\npath = \"src/main.slime\"\n",
    );
    tmp.write("proj/src/main.slime", src);
    Command::new(env!("CARGO_BIN_EXE_slime"))
        .args(["run", "--no-record", "--backend", "vm"])
        .arg(&pkg)
        .output()
        .expect("run slime vm")
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
}

#[test]
fn control_existing_utf8_json_csv_wire_pass() {
    let src = r#"
use std.utf8.{validate_utf8_slice}
use std.json.{JsonLimits, JsonSummaryEvent, parse_json_slice_events}
use std.csv.{CsvConfig, CsvSummaryEvent, parse_csv_slice_events}
use std.wire.{wire_encode_struct, wire_decode_struct}

@copy
struct Pair { a: i32, b: u64 }

pub fn main() -> i32 {
    let utf8_ok = validate_utf8_slice("aé€😀".as_bytes(), 0usize, 10usize)
    let Ok(sc) = utf8_ok else { return 1 }
    if sc != 4usize { return 2 }

    let zj = JsonSummaryEvent { kind: 0u32, aux: 0u32, len: 0usize, hash: 0u64 }
    let mut jev = [zj; 8]
    let Ok(jn) = parse_json_slice_events("[1,2]".as_bytes(), JsonLimits.strict_default(), mut jev) else { return 3 }
    if jn != 5usize { return 4 }

    let zc = CsvSummaryEvent { kind: 0u32, record_idx: 0u64, field_or_count: 0u32, len: 0usize, hash: 0u64 }
    let mut cev = [zc; 8]
    let Ok(cn) = parse_csv_slice_events("a,b\n".as_bytes(), CsvConfig.rfc4180_default(), mut cev) else { return 5 }
    if cn != 4usize { return 6 }

    let p = Pair { a: -7i32, b: 42u64 }
    let mut buf = [0u8; 32]
    let Ok(wn) = wire_encode_struct(mut buf, p) else { return 7 }
    let mut out = Pair { a: 0i32, b: 0u64 }
    let Ok(dec) = wire_decode_struct(buf[0usize..wn], mut out) else { return 8 }
    if dec.a != -7i32 || dec.b != 42u64 { return 9 }
    0
}
"#;
    let out = run_slime(src, "ctrl-codecs");
    assert!(
        out.status.success(),
        "control failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn control_serde_basic_roundtrip_pass() {
    let src = r#"
use std.serde.{try_json_encode_struct, try_json_decode, struct_eq}

struct Item { id: i32, name: String }

pub fn main() -> i32 {
    let item = Item { id: 9i32, name: String.from("widget") }
    let Ok(js) = try_json_encode_struct(item) else { return 1 }
    let Ok(rt) = try_json_decode.<Item>(js.as_str()) else { return 2 }
    if !struct_eq(item, rt) { return 3 }
    0
}
"#;
    let out = run_slime(src, "ctrl-serde");
    assert!(
        out.status.success(),
        "control serde failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn gap_grapheme_segmentation_separates_bytes_scalars_graphemes() {
    let src = r#"
use std.utf8.{count_graphemes_slice}

pub fn main() -> i32 {
    let combining = "e\u{0301}".as_bytes()
    let Ok(g1) = count_graphemes_slice(combining, 0usize, combining.len()) else { return 1 }
    if g1 != 1usize { return 2 }
    let flag = "🇺🇸".as_bytes()
    let Ok(g2) = count_graphemes_slice(flag, 0usize, flag.len()) else { return 3 }
    if g2 != 1usize { return 4 }
    let zwj = "👨\u{200d}👩\u{200d}👧\u{200d}👦".as_bytes()
    let Ok(g3) = count_graphemes_slice(zwj, 0usize, zwj.len()) else { return 5 }
    if g3 != 1usize { return 6 }
    let crlf = "\r\n".as_bytes()
    let Ok(g4) = count_graphemes_slice(crlf, 0usize, crlf.len()) else { return 7 }
    if g4 != 1usize { return 8 }
    0
}
"#;
    let out = run_slime(src, "gap-grapheme");
    assert!(
        out.status.success(),
        "grapheme segmentation missing:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn gap_ndjson_streaming_and_borrowed_json_cursor() {
    let src = r#"
use std.json.{NdjsonParser, JsonLimits, JsonSliceCursor}

pub fn main() -> i32 {
    let _p = NdjsonParser.new(JsonLimits.strict_default())
    let _c = JsonSliceCursor.new("{\"a\":1}")
    0
}
"#;
    let out = run_slime(src, "gap-ndjson");
    assert!(
        out.status.success(),
        "NDJSON/borrowed JSON missing:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn gap_csv_writer_and_borrowed_cursor() {
    let src = r#"
use std.csv.{write_csv_field, CsvSliceCursor, CsvConfig}

pub fn main() -> i32 {
    let mut dst = [0u8; 32]
    let Ok(n) = write_csv_field("a,b".as_bytes(), CsvConfig.rfc4180_default(), mut dst, 0usize) else { return 1 }
    if n != 5usize { return 2 }
    let _c = CsvSliceCursor.new("a,b\n", CsvConfig.rfc4180_default())
    0
}
"#;
    let out = run_slime(src, "gap-csv");
    assert!(
        out.status.success(),
        "CSV writer/borrowed cursor missing:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn gap_wire_lossless_binary_and_float_frames() {
    let src = r#"
use std.wire.{wire_write_bytes, wire_write_f64, WireFrameDecoder}

pub fn main() -> i32 {
    let mut buf = [0u8; 64]
    let Ok(p) = wire_write_bytes(mut buf, 0usize, [0u8, 255u8, 128u8]) else { return 1 }
    let Ok(_) = wire_write_f64(mut buf, p, -0.0f64) else { return 2 }
    let _d = WireFrameDecoder.new(1024usize)
    0
}
"#;
    let out = run_slime(src, "gap-wire");
    assert!(
        out.status.success(),
        "Wire binary/float/frame API missing:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn gap_compress_limits_and_incremental_checksums() {
    let src = r#"
use std.compress.{crc32_update, adler32_update, zlib_decompress_limited, gzip_decompress_limited}

pub fn main() -> i32 {
    let _ = crc32_update(0u32, "abc".as_bytes())
    let _ = adler32_update(1u32, "abc".as_bytes())
    let _ = zlib_decompress_limited([0u8; 0], 64usize)
    let _ = gzip_decompress_limited([0u8; 0], 64usize)
    0
}
"#;
    let out = run_slime(src, "gap-compress");
    assert!(
        out.status.success(),
        "compress limited/incremental API missing:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn gap_serde_supports_configurable_limits_and_bytes() {
    let src = r#"
use std.serde.{JsonCodecLimits, try_json_decode_with_limits}

struct Boxed { data: Vec<u8> }

pub fn main() -> i32 {
    let lim = JsonCodecLimits { max_bytes: 2097152usize, max_depth: 64usize }
    let _ = try_json_decode_with_limits.<Boxed>("{\"data\":[1,2]}", lim)
    0
}
"#;
    let out = run_slime(src, "gap-serde");
    assert!(
        out.status.success(),
        "serde configurable limits missing:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn gap_stream_and_raised_bar_format_modules_exist() {
    let std_dir = repo_root().join("std");
    let required = [
        "stream.slime",
        "io_stream.slime",
        "toml.slime",
        "yaml.slime",
        "xml.slime",
        "msgpack.slime",
        "protobuf.slime",
        "tar.slime",
        "zip.slime",
        "arrow.slime",
        "parquet.slime",
    ];
    let missing: Vec<&str> = required
        .iter()
        .copied()
        .filter(|name| !std_dir.join(name).is_file())
        .collect();
    assert!(
        missing.is_empty(),
        "missing L10 std modules: {}",
        missing.join(", ")
    );
}
