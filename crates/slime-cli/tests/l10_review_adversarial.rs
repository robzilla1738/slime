//! Independent blind adversarial review tests for L10 streaming and data-exchange codecs.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("unix time")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "slime-l10-rev-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn write(&self, rel: &str, contents: &str) -> PathBuf {
        let path = self.0.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(&path, contents).expect("write file");
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn slime() -> Command {
    Command::new(env!("CARGO_BIN_EXE_slime"))
}

fn run_slime_probe(label: &str, edition: &str, code: &str) -> (bool, String, String) {
    let dir = TempDir::new(label);
    let pkg = dir.0.join(label);
    dir.write(
        &format!("{label}/slime.toml"),
        &format!(
            "[package]\nname = \"{label}\"\nversion = \"0.1.0\"\nedition = \"{edition}\"\n\n[[bin]]\nname = \"{label}\"\npath = \"src/main.slime\"\n"
        ),
    );
    dir.write(&format!("{label}/src/main.slime"), code);
    let out = slime()
        .args(["run", "--no-record", "--backend", "vm"])
        .arg(&pkg)
        .output()
        .expect("run slime vm");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn to_slime_bytes(data: &[u8]) -> String {
    let mut s = String::from("[");
    for (i, b) in data.iter().enumerate() {
        if i > 0 {
            s.push_str(", ");
        }
        s.push_str(&format!("{b}u8"));
    }
    s.push(']');
    s
}

#[test]
fn l10_review_utf8_json_csv_serde_compress() {
    let py = Command::new("python3")
        .args([
            "-c",
            "import struct, zlib; v=float('0.'+'1'*799+'e308'); print(struct.unpack('<Q',struct.pack('<d',v))[0]); z=zlib.compress(bytes((i*37)&255 for i in range(4096))+b'ABCDEFGH'*200, level=9); print(','.join(str(b) for b in z))",
        ])
        .output()
        .expect("py oracle");
    assert!(py.status.success());
    let py_out = String::from_utf8_lossy(&py.stdout);
    let mut lines = py_out.lines();
    let expected_bits: u64 = lines.next().expect("bits").trim().parse().expect("u64 bits");
    let dyn_z_bytes: Vec<u8> = lines
        .next()
        .expect("zlib bytes")
        .split(',')
        .map(|s| s.parse().expect("u8"))
        .collect();
    let long_dec = format!("{{\"x\":0.{}e308}}", "1".repeat(799));

    let code = format!(
        r#"
use std.utf8.{{GraphemeSegmenter, Utf8Policy, GraphemeEvent, text_metrics_slice}}
use std.json.{{NdjsonParser, NdjsonEvent, JsonLimits, JsonEvent}}
use std.csv.{{CsvConfig, CsvSliceCursor}}
use std.serde.{{try_json_decode, try_json_decode_struct, try_json_encode_struct, JsonCodecLimits, try_json_decode_with_limits}}
use std.compress.{{zlib_decompress_limited}}

struct TxRow {{ id: i32, name: String }}
struct FloatRow {{ x: f64 }}
struct StrRow {{ s: String }}
struct U8Row {{ n: u8 }}

fn report(name: str, ok: bool) uses {{ Stdio }} {{
    let mut s = String.from(if ok {{ "PASS:" }} else {{ "FAIL:" }})
    s.push_str(name)
    println(s.as_str())
}}

pub fn main() -> i32 uses {{ Stdio }} {{
    let flag_pair = "e\u{{0301}}🇺🇸🇬🇧".as_bytes()
    let ctrl_ok = match text_metrics_slice(flag_pair, 0usize, flag_pair.len()) {{
        Ok(m) => m.byte_len == 19usize && m.scalar_len == 6usize && m.grapheme_len == 3usize,
        Err(_) => false,
    }}
    report("control_utf8_flag_pairs", ctrl_ok)

    // GraphemeSegmenter Replace span on [0xC3, 'a'] must be non-overlapping: [0..1] then [1..2]
    let mut seg = GraphemeSegmenter.new(Utf8Policy.Replace)
    let _ = seg.feed_byte(0xc3u8)
    let ev1 = seg.feed_byte(97u8)
    let ev2 = if seg.has_pending() {{ seg.drain_pending() }} else {{ GraphemeEvent.NeedMore }}
    let ev3 = seg.finish()
    let mut g_ok = true
    match ev1 {{
        GraphemeEvent.NeedMore => {{}},
        GraphemeEvent.Cluster(sp) => {{ if sp.byte_end != 1usize {{ g_ok = false }} }},
        _ => {{ g_ok = false }},
    }}
    match ev2 {{
        GraphemeEvent.Cluster(sp) => {{ if sp.byte_start != 0usize || sp.byte_end != 1usize {{ g_ok = false }} }},
        _ => {{ g_ok = false }},
    }}
    match ev3 {{
        GraphemeEvent.Cluster(sp) => {{ if sp.byte_start != 1usize || sp.byte_end != 2usize {{ g_ok = false }} }},
        _ => {{ g_ok = false }},
    }}
    report("utf8_grapheme_replace_non_overlapping_span", g_ok)

    // NDJSON bare number line "42\n" emits RecordEvent(Number) before RecordDone
    let nd = "42\n".as_bytes()
    let mut np = NdjsonParser.new(JsonLimits.strict_default())
    let mut saw_num = false
    let mut saw_done = false
    for i in 0usize..nd.len() {{
        match np.feed_byte(nd[i]) {{
            NdjsonEvent.RecordEvent {{ record_idx: _, event }} => {{
                match event {{ JsonEvent.Number {{ start: _, len: _, hash: _ }} => {{ saw_num = true }}, _ => {{}} }}
            }},
            NdjsonEvent.RecordDone {{ record_idx: _, record_bytes: _ }} => {{ saw_done = true }},
            _ => {{}},
        }}
        while np.has_pending() {{
            match np.drain_pending() {{
                NdjsonEvent.RecordEvent {{ record_idx: _, event }} => {{
                    match event {{ JsonEvent.Number {{ start: _, len: _, hash: _ }} => {{ saw_num = true }}, _ => {{}} }}
                }},
                NdjsonEvent.RecordDone {{ record_idx: _, record_bytes: _ }} => {{ saw_done = true }},
                _ => {{}},
            }}
        }}
    }}
    report("ndjson_bare_number_emits_number_event", saw_num && saw_done)

    // NDJSON DuplicateKey error reports stream-adjusted key start offset (12) on line 2
    let nd_dup = "true\n{{\"a\":1,\"\\u0061\":2}}\n".as_bytes()
    let mut np2 = NdjsonParser.new(JsonLimits.strict_default())
    let mut dup_off = 9999usize
    let mut dup_line = 0u64
    for i in 0usize..nd_dup.len() {{
        match np2.feed_byte(nd_dup[i]) {{
            NdjsonEvent.Error {{ record_idx: _, line, byte_offset, kind: _ }} => {{
                dup_line = line; dup_off = byte_offset.to_usize(); break
            }},
            _ => {{}},
        }}
        while np2.has_pending() {{
            match np2.drain_pending() {{
                NdjsonEvent.Error {{ record_idx: _, line, byte_offset, kind: _ }} => {{
                    dup_line = line; dup_off = byte_offset.to_usize(); break
                }},
                _ => {{}},
            }}
        }}
        if dup_line != 0u64 {{ break }}
    }}
    report("ndjson_dup_key_reports_key_start_offset", dup_line == 2u64 && dup_off == 12usize)

    // CsvSliceCursor enforces max_field_bytes and closing-delimiter max_record_bytes
    let mut ccfg = CsvConfig.rfc4180_default()
    ccfg.max_field_bytes = 2usize
    ccfg.max_record_bytes = 64usize
    let mut ccur = CsvSliceCursor.new("abcd,1", ccfg)
    report("csv_slice_cursor_enforces_max_field_bytes", ccur.next_field("abcd,1").is_err())

    let mut ccfg2 = CsvConfig.rfc4180_default()
    ccfg2.max_record_bytes = 3usize
    let mut ccur2 = CsvSliceCursor.new("\"a\",b", ccfg2)
    report("csv_slice_cursor_record_limit_on_closing_delim", ccur2.next_field("\"a\",b").is_err())

    // serde: lone low surrogate, -0 u8, transactional decode, -0.0 f64, depth clamp at 64, 799-digit decimal
    report("serde_rejects_lone_low_surrogate", try_json_decode.<StrRow>("{{\"s\":\"\\uDC00\"}}").is_err())
    report("serde_rejects_neg_zero_u8", try_json_decode.<U8Row>("{{\"n\":-0}}").is_err())
    let mut tx = TxRow {{ id: 77i32, name: String.from("keep") }}
    let tx_err = try_json_decode_struct("{{\"id\":1,\"name\":123}}", mut tx).is_err()
    report("serde_transactional_decode_unchanged", tx_err && tx.id == 77i32 && tx.name == "keep")
    let fz_ok = match try_json_encode_struct(FloatRow {{ x: -0.0f64 }}) {{
        Ok(enc) => match try_json_decode.<FloatRow>(enc.as_str()) {{
            Ok(dec) => dec.x.to_bits() == (-0.0f64).to_bits(),
            Err(_) => false,
        }},
        Err(_) => false,
    }}
    report("serde_preserves_neg_zero_f64", fz_ok)

    let mut d65 = String.new()
    for _ in 0usize..65usize {{ d65.push_str("[") }}
    d65.push_str("1")
    for _ in 0usize..65usize {{ d65.push_str("]") }}
    let jlim = JsonCodecLimits {{ max_bytes: 1024usize, max_depth: 100usize }}
    let d65_clamped = match try_json_decode_with_limits.<Vec<i32>>(d65.as_str(), jlim) {{
        Err(e) => e.kind == std.serde.JsonDecodeKind.DepthLimit,
        Ok(_) => false,
    }}
    report("serde_clamps_depth_consistently_at_64", d65_clamped)

    let dec_res = match try_json_decode.<FloatRow>({long_dec:?}) {{
        Ok(r) => r.x.to_bits() == {expected_bits}u64,
        Err(_) => false,
    }}
    report("serde_799_digit_decimal_exact", dec_res)

    // compress: Python zlib level=9 dynamic Huffman interop
    let dyn_z = {dyn_z}
    let dyn_ok = match zlib_decompress_limited(dyn_z, 65536usize) {{
        Ok(out) => out.len() == 5696usize,
        Err(_) => false,
    }}
    report("compress_python_zlib9_dynamic_huffman", dyn_ok)
    0
}}
"#,
        dyn_z = to_slime_bytes(&dyn_z_bytes),
    );
    // Replace std.serde.JsonDecodeKind with imported JsonDecodeKind
    let code = code
        .replace(
            "use std.serde.{try_json_decode, try_json_decode_struct, try_json_encode_struct, JsonCodecLimits, try_json_decode_with_limits}",
            "use std.serde.{try_json_decode, try_json_decode_struct, try_json_encode_struct, JsonCodecLimits, try_json_decode_with_limits, JsonDecodeKind}",
        )
        .replace("std.serde.JsonDecodeKind.DepthLimit", "JsonDecodeKind.DepthLimit")
        .replace("{\"a\":1,\"\\u0061\":2}", "{\"a\":1,\"\\\\u0061\":2}");
    let (ok, stdout, stderr) = run_slime_probe("l10_rev_u", "0.4", &code);
    assert!(ok, "probe failed:\nSTDOUT:\n{stdout}\nSTDERR:\n{stderr}");
    let fails: Vec<&str> = stdout.lines().filter(|l| l.starts_with("FAIL:")).collect();
    assert!(fails.is_empty(), "failures:\n{}\nSTDOUT:\n{stdout}", fails.join("\n"));
}

#[test]
fn l10_review_toml_yaml_xml() {
    let code = r#"
use std.toml.{parse_toml, TomlLimits, toml_encode_struct, TomlValue}
use std.yaml.{parse_yaml, YamlLimits, yaml_encode_struct}
use std.xml.{parse_xml, XmlLimits, xml_encode_struct, XmlEvent}

struct TextCfg { label: String, count: i32 }

fn report(name: str, ok: bool) uses { Stdio } {
    let mut s = String.from(if ok { "PASS:" } else { "FAIL:" })
    s.push_str(name)
    println(s.as_str())
}

pub fn main() -> i32 uses { Stdio } {
    // 1. UTF-8 encode & parse round-trips (previously 6 OutOfBounds VM traps)
    let toml_utf8_ok = match toml_encode_struct(TextCfg { label: String.from("café"), count: 1i32 }) {
        Ok(s) => match parse_toml(s.as_str(), TomlLimits.strict_default()) {
            Ok(mut es) => {
                if es.len() == 2usize {
                    let _ = es.pop()
                    match es.pop() {
                        Some(entry) => match entry.value { TomlValue.Str(v) => v == "café", _ => false },
                        None => false,
                    }
                } else { false }
            },
            Err(_) => false,
        },
        Err(_) => false,
    }
    report("toml_utf8_encode_roundtrip", toml_utf8_ok)
    report("toml_bare_utf8_no_trap", parse_toml("a = café\n", TomlLimits.strict_default()).is_err())

    let yaml_utf8_ok = match yaml_encode_struct(TextCfg { label: String.from("café😀"), count: 1i32 }) {
        Ok(s) => match parse_yaml(s.as_str(), YamlLimits.strict_default()) {
            Ok(mut es) => {
                if es.len() == 2usize {
                    let _ = es.pop()
                    match es.pop() { Some(ev) => ev.value == "café😀", None => false }
                } else { false }
            },
            Err(_) => false,
        },
        Err(_) => false,
    }
    report("yaml_utf8_encode_roundtrip", yaml_utf8_ok)
    let yaml_dq_ok = match parse_yaml("a: \"café\"\n", YamlLimits.strict_default()) {
        Ok(mut es) => match es.pop() { Some(ev) => ev.value == "café", None => false },
        Err(_) => false,
    }
    report("yaml_dq_utf8_no_trap", yaml_dq_ok)
    let yaml_sq_ok = match parse_yaml("a: 'café'\n", YamlLimits.strict_default()) {
        Ok(mut es) => match es.pop() { Some(ev) => ev.value == "café", None => false },
        Err(_) => false,
    }
    report("yaml_sq_utf8_no_trap", yaml_sq_ok)

    let xml_utf8_ok = match xml_encode_struct("cfg", TextCfg { label: String.from("café😀"), count: 1i32 }) {
        Ok(s) => match parse_xml(s.as_str(), XmlLimits.strict_default()) {
            Ok(mut es) => {
                if es.len() == 8usize {
                    let _ = es.pop(); let _ = es.pop(); let _ = es.pop(); let _ = es.pop(); let _ = es.pop()
                    match es.pop() {
                        Some(ev) => match ev { XmlEvent.Text(t) => t == "café😀", _ => false },
                        None => false,
                    }
                } else { false }
            },
            Err(_) => false,
        },
        Err(_) => false,
    }
    report("xml_utf8_encode_roundtrip", xml_utf8_ok)

    // 2. TOML structure, escaping, limits, numbers
    report("toml_array_of_tables", parse_toml("[[items]]\nname = \"a\"\n[[items]]\nname = \"b\"\n", TomlLimits.strict_default()).is_ok())
    report("toml_rejects_duplicate_table_header", parse_toml("[srv]\na = 1\n[srv]\nb = 2\n", TomlLimits.strict_default()).is_err())
    report("toml_quoted_dot_key_no_collision", parse_toml("[a.b]\nc = 1\n[a]\n\"b.c\" = 2\n", TomlLimits.strict_default()).is_ok())
    report("toml_inline_table", parse_toml("t = { a = 1, b = 2 }\n", TomlLimits.strict_default()).is_ok())
    let toml_ctrl_ok = match toml_encode_struct(TextCfg { label: String.from("a\x01b"), count: 2i32 }) {
        Ok(s) => parse_toml(s.as_str(), TomlLimits.strict_default()).is_ok(),
        Err(_) => false,
    }
    report("toml_escapes_control_chars", toml_ctrl_ok)
    let mut tlim_ent = TomlLimits.strict_default()
    tlim_ent.max_entries = 2usize
    report("toml_array_respects_max_entries", parse_toml("a = [1, 2, 3, 4, 5]\n", tlim_ent).is_err())
    report("toml_rejects_double_underscore", parse_toml("a = 1__0\n", TomlLimits.strict_default()).is_err())
    report("toml_accepts_hex_int", parse_toml("a = 0x10\n", TomlLimits.strict_default()).is_ok())

    // 3. YAML single-quoted key with '' and colon
    let yaml_sq_key = match parse_yaml("'it''s: ok': 'val'\n", YamlLimits.strict_default()) {
        Ok(mut es) => match es.pop() {
            Some(ev) => ev.key == "it's: ok" && ev.value == "val",
            None => false,
        },
        Err(_) => false,
    }
    report("yaml_single_quoted_key_with_escaped_quote_and_colon", yaml_sq_key)

    // 4. XML 1.0 strict rejections
    report("xml_rejects_multiple_roots", parse_xml("<a/><b/>", XmlLimits.strict_default()).is_err())
    report("xml_rejects_attr_without_ws", parse_xml("<a x=\"1\"y=\"2\"/>", XmlLimits.strict_default()).is_err())
    report("xml_rejects_lt_in_attr", parse_xml("<a x=\"1<2\"/>", XmlLimits.strict_default()).is_err())
    report("xml_rejects_double_dash_in_comment", parse_xml("<a><!-- x--y --></a>", XmlLimits.strict_default()).is_err())
    report("xml_rejects_cdata_end_in_text", parse_xml("<a>]]></a>", XmlLimits.strict_default()).is_err())
    report("xml_rejects_invalid_name_start", parse_xml("<123/>", XmlLimits.strict_default()).is_err())
    report("xml_rejects_illegal_char_ref", parse_xml("<a>&#1;</a>", XmlLimits.strict_default()).is_err())
    0
}
"#;
    let (ok, stdout, stderr) = run_slime_probe("l10_tyx_r2", "0.4", code);
    assert!(ok, "toml/yaml/xml probe failed:\nSTDOUT:\n{stdout}\nSTDERR:\n{stderr}");
    let fails: Vec<&str> = stdout.lines().filter(|l| l.starts_with("FAIL:")).collect();
    assert!(fails.is_empty(), "failures:\n{}\nSTDOUT:\n{stdout}", fails.join("\n"));
}

#[test]
fn l10_review_binary_archive_dos_and_channel() {
    let dir = TempDir::new("bin_dos");
    let py = r#"
import io, struct, sys, tarfile, zlib
from pathlib import Path
d = Path(sys.argv[1])

long_name = ("a/" * 55) + "file.txt"
tb = io.BytesIO()
with tarfile.open(fileobj=tb, mode="w", format=tarfile.USTAR_FORMAT) as tf:
    data = b"ustar-prefix-payload"
    ti = tarfile.TarInfo(name=long_name); ti.size = len(data)
    tf.addfile(ti, io.BytesIO(data))
(d / "prefix.tar").write_bytes(tb.getvalue())

bad_hdr = bytearray(512)
bad_hdr[0:8] = b"file.txt"
bad_hdr[100:108] = b"0000644\0"
bad_hdr[108:116] = b"0000000\0"
bad_hdr[116:124] = b"0000000\0"
bad_hdr[124:136] = b"00000000000\0"
bad_hdr[136:148] = b"00000000000\0"
bad_hdr[148:156] = b"        "
bad_hdr[156:157] = b"0"
bad_hdr[257:263] = b"ustar\0"
bad_hdr[263:265] = b"00"
bad_hdr[345:351] = b"../etc"
chk = sum(bad_hdr)
bad_hdr[148:155] = f"{chk:07o}".encode()
bad_hdr[155:156] = b" "
(d / "prefix_escape.tar").write_bytes(bytes(bad_hdr) + b"\0" * 1024)

# Zip with trailing garbage after DEFLATE stream
raw = b"hello world " * 20
c = zlib.compressobj(level=9, wbits=-15)
bad_def = c.compress(raw) + c.flush() + b"\xde\xad\xbe\xef"
crc = zlib.crc32(raw) & 0xffffffff
name = b"a.txt"
lfh = struct.pack("<IHHHHHIIIHH", 0x04034b50, 20, 0, 8, 0, 0, crc, len(bad_def), len(raw), len(name), 0) + name + bad_def
cd_off = len(lfh)
cd = struct.pack("<IHHHHHHIIIHHHHHII", 0x02014b50, 20, 20, 0, 8, 0, 0, crc, len(bad_def), len(raw), len(name), 0, 0, 0, 0, 0, 0) + name
eocd = struct.pack("<IHHHHIIH", 0x06054b50, 0, 0, 1, 1, len(cd), cd_off, 0)
(d / "z_trail.zip").write_bytes(lfh + cd + eocd)

# Parquet footer with valid field and NO trailing STOP byte
f_nostop = bytes([0x15, 0x02, 0x26, 0x00, 0x11])
(d / "nostop.parquet").write_bytes(b"PAR1" + f_nostop + struct.pack("<I", len(f_nostop)) + b"PAR1")

# Parquet footer with nested LIST<BOOL_TRUE>(65536) exceeding step cap quickly
footer = bytearray()
for _ in range(3):
    footer += bytes([0x09, 0xc6, 0x01, 0xf1, 0x80, 0x80, 0x04]) # field 99, LIST of 65536 BOOL_TRUE
footer.append(0x00)
(d / "step_bomb.parquet").write_bytes(b"PAR1" + bytes(footer) + struct.pack("<I", len(footer)) + b"PAR1")
"#;
    let gen = Command::new("python3").args(["-c", py]).arg(&dir.0).output().expect("py");
    assert!(gen.status.success(), "{}", String::from_utf8_lossy(&gen.stderr));

    let prefix_tar = fs::read(dir.0.join("prefix.tar")).expect("read prefix.tar");
    let escape_tar = fs::read(dir.0.join("prefix_escape.tar")).expect("read prefix_escape.tar");
    let z_trail = fs::read(dir.0.join("z_trail.zip")).expect("read z_trail.zip");
    let nostop = fs::read(dir.0.join("nostop.parquet")).expect("read nostop.parquet");
    let step_bomb = fs::read(dir.0.join("step_bomb.parquet")).expect("read step_bomb.parquet");
    let long_zip_name = "a".repeat(65536);

    let code = format!(
        r#"
use std.wire.{{WireFrameDecoder, WireFrameEvent, WireError, wire_write_frame, wire_read_bool, wire_read_varint_u64}}
use std.msgpack.{{MsgPackLimits, msgpack_encode_struct, msgpack_decode_struct, validate_msgpack, mp_write_map_header, mp_write_str, mp_write_array_header, mp_write_uint, mp_write_bool}}
use std.protobuf.{{ProtoLimits, proto_encode_struct, proto_decode_struct}}
use std.tar.{{TarCursor, TarLimits, tar_write_entry}}
use std.zip.{{ZipLimits, zip_list_entries, zip_extract_entry, zip_write_stored_single}}
use std.arrow.{{ArrowLimits, arrow_write_i64_batch, arrow_read_frame, arrow_read_i64_body}}
use std.parquet.{{ParquetLimits, ParquetFileInfo, parquet_read_info, parquet_read_i64_col}}
use std.io_stream.{{ChanByteStream}}

@copy
struct SmallInts {{ a: u8, b: i8, c: u16, d: i16 }}
@copy
struct BoolRow {{ ok: bool }}

fn report(name: str, ok: bool) uses {{ Stdio }} {{
    let mut s = String.from(if ok {{ "PASS:" }} else {{ "FAIL:" }})
    s.push_str(name)
    println(s.as_str())
}}

pub fn main() -> i32 uses {{ Stdio }} {{
    // ZIP checks
    report("zip_65536_name_err_not_trap", zip_write_stored_single("{long_zip_name}", "x".as_bytes()).is_err())
    report("zip_rejects_windows_drive_abs", zip_write_stored_single("C:/evil", "x".as_bytes()).is_err())
    report("zip_rejects_windows_drive_rel", zip_write_stored_single("C:evil", "x".as_bytes()).is_err())

    let Ok(mut zarc) = zip_write_stored_single("ok.txt", "hello".as_bytes()) else {{ return 1 }}
    let zlen = zarc.len()
    zarc[zlen - 2usize] = 24u8
    zarc[zlen - 1usize] = 0u8
    zarc.push(0x50u8); zarc.push(0x4bu8); zarc.push(0x05u8); zarc.push(0x06u8)
    for _ in 0usize..20usize {{ zarc.push(0u8) }}
    let zeocd_ok = match zip_list_entries(zarc.as_slice(), ZipLimits.strict_default()) {{
        Ok(es) => es.len() == 1usize,
        Err(_) => false,
    }}
    report("zip_eocd_comment_spoof_preserves_entry", zeocd_ok)

    let Ok(mut zcrc) = zip_write_stored_single("ok.txt", "hello".as_bytes()) else {{ return 1 }}
    let Ok(zlist) = zip_list_entries(zcrc.as_slice(), ZipLimits.strict_default()) else {{ return 1 }}
    zcrc[14] = zcrc[14] ^ 0xffu8
    report("zip_extract_rejects_lfh_cd_crc_mismatch", zip_extract_entry(zcrc.as_slice(), zlist[0], ZipLimits.strict_default()).is_err())

    let Ok(mut zn) = zip_write_stored_single("safe.txt", "hello".as_bytes()) else {{ return 1 }}
    let Ok(zn_list) = zip_list_entries(zn.as_slice(), ZipLimits.strict_default()) else {{ return 1 }}
    zn[30] = 65u8
    report("zip_extract_rejects_lfh_cd_name_mismatch", zip_extract_entry(zn.as_slice(), zn_list[0], ZipLimits.strict_default()).is_err())

    let z_trail = {z_trail}
    let zt_ok = match zip_list_entries(z_trail, ZipLimits.strict_default()) {{
        Ok(es) => zip_extract_entry(z_trail, es[0], ZipLimits.strict_default()).is_err(),
        Err(_) => true,
    }}
    report("zip_rejects_trailing_deflate_garbage", zt_ok)

    // TAR checks
    let prefix_tar = {prefix_tar}
    let mut c1 = TarCursor.new(TarLimits.strict_default())
    let p_ok = match c1.next_entry(prefix_tar) {{
        Ok(Some(e)) => match (c1.borrow_prefix(prefix_tar, e), c1.borrow_name(prefix_tar, e)) {{
            (Ok(pfx), Ok(nm)) => pfx.len() + 1usize + nm.len() > 100usize,
            _ => false,
        }},
        _ => false,
    }}
    report("tar_reads_ustar_prefix_full_path", p_ok)
    let escape_tar = {escape_tar}
    let mut c2 = TarCursor.new(TarLimits.strict_default())
    report("tar_rejects_dotdot_in_ustar_prefix", c2.next_entry(escape_tar).is_err())
    let mut tbuf = [0u8; 2048]
    report("tar_rejects_windows_drive_abs", tar_write_entry(mut tbuf, 0usize, "C:/evil", "x".as_bytes(), 0o644u32).is_err())
    report("tar_rejects_windows_drive_rel", tar_write_entry(mut tbuf, 0usize, "C:evil", "x".as_bytes(), 0o644u32).is_err())
    let mut t1 = [0u8; 1536]
    let Ok(tp1) = tar_write_entry(mut t1, 0usize, "a.txt", "x".as_bytes(), 0o644u32) else {{ return 1 }}
    let mut tcur1 = TarCursor.new(TarLimits.strict_default())
    let Ok(Some(_)) = tcur1.next_entry(t1[0usize..(tp1 + 512usize)]) else {{ return 1 }}
    report("tar_requires_two_block_eof", tcur1.next_entry(t1[0usize..(tp1 + 512usize)]).is_err())

    // Arrow checks
    let mut ab = arrow_write_i64_batch([1i64, 2i64])
    ab[30] = 1u8
    let arrow_reject = match arrow_read_frame(ab.as_slice(), 0usize, ArrowLimits.strict_default()) {{
        Ok((Some(fr), _)) => arrow_read_i64_body(ab.as_slice(), fr, ArrowLimits.strict_default()).is_err(),
        _ => true,
    }}
    report("arrow_read_i64_body_rejects_schema_frame", arrow_reject)

    // Parquet checks
    let nostop = {nostop}
    report("parquet_rejects_missing_stop_byte_clean", parquet_read_info(nostop, ParquetLimits.strict_default()).is_err())
    let bad_info = ParquetFileInfo {{ version: 1i32, num_rows: 10i64, data_start: 4usize, data_end: 84usize, footer_start: 84usize, footer_end: 90usize }}
    report("parquet_read_i64_col_bounds_check", parquet_read_i64_col([0u8; 16], bad_info).is_err())
    let step_bomb = {step_bomb}
    report("parquet_skip_value_enforces_step_budget", parquet_read_info(step_bomb, ParquetLimits.strict_default()).is_err())

    // Wire checks
    let mut wf = [0u8; 32]
    let Ok(wn) = wire_write_frame(mut wf, 0usize, "hi".as_bytes(), 16usize) else {{ return 1 }}
    wf[4] = wf[4] ^ 0xffu8
    let mut dec = WireFrameDecoder.new(16usize)
    let mut dst = [0u8; 16]
    for i in 0usize..wn {{ let _ = dec.feed_byte(wf[i], mut dst) }}
    let sticky_ok = match dec.feed_byte(0u8, mut dst) {{
        WireFrameEvent.Error {{ offset: _, kind }} => kind == WireError.ChecksumMismatch,
        _ => false,
    }}
    report("wire_frame_preserves_sticky_error_kind", sticky_ok)
    report("wire_rejects_non_bool_byte", wire_read_bool([2u8], 0usize).is_err())
    report("wire_rejects_overlong_varint", wire_read_varint_u64([0x80u8, 0x00u8], 0usize).is_err())

    // MsgPack & Protobuf checks
    let si = SmallInts {{ a: 7u8, b: -3i8, c: 300u16, d: -500i16 }}
    let mut mb = [0u8; 64]
    let Ok(mlen) = msgpack_encode_struct(mut mb, si) else {{ return 1 }}
    let mut mz = SmallInts {{ a: 0u8, b: 0i8, c: 0u16, d: 0i16 }}
    report("msgpack_small_int_symmetry", msgpack_decode_struct(mb[0usize..mlen], mut mz, MsgPackLimits.strict_default()).is_ok())
    let mut pb = [0u8; 64]
    let Ok(plen) = proto_encode_struct(mut pb, si) else {{ return 1 }}
    let mut pz = SmallInts {{ a: 0u8, b: 0i8, c: 0u16, d: 0i16 }}
    report("protobuf_small_int_symmetry", proto_decode_struct(pb[0usize..plen], mut pz, ProtoLimits.strict_default()).is_ok())

    let mut mu = [0u8; 64]
    let Ok(p1) = mp_write_map_header(mut mu, 0usize, 2usize) else {{ return 1 }}
    let Ok(p2) = mp_write_str(mut mu, p1, "extra") else {{ return 1 }}
    let Ok(p3) = mp_write_array_header(mut mu, p2, 2usize) else {{ return 1 }}
    let Ok(p4) = mp_write_uint(mut mu, p3, 1u64) else {{ return 1 }}
    let Ok(p5) = mp_write_uint(mut mu, p4, 2u64) else {{ return 1 }}
    let Ok(p6) = mp_write_str(mut mu, p5, "ok") else {{ return 1 }}
    let Ok(p7) = mp_write_bool(mut mu, p6, true) else {{ return 1 }}
    let mut br = BoolRow {{ ok: false }}
    let mp_skip = match msgpack_decode_struct(mu[0usize..p7], mut br, MsgPackLimits.strict_default()) {{
        Ok(d) => d.ok,
        Err(_) => false,
    }}
    report("msgpack_decode_skips_unknown_container", mp_skip)

    let mut mt = [0u8; 32]
    let Ok(tl) = msgpack_encode_struct(mut mt, BoolRow {{ ok: true }}) else {{ return 1 }}
    mt[tl] = 0xc0u8
    let mut br2 = BoolRow {{ ok: false }}
    report("msgpack_decode_rejects_trailing_bytes", msgpack_decode_struct(mt[0usize..(tl + 1usize)], mut br2, MsgPackLimits.strict_default()).is_err())

    let mut ml = MsgPackLimits.strict_default()
    ml.max_items = 3usize
    let mut ma = [0u8; 16]
    let Ok(a1) = mp_write_array_header(mut ma, 0usize, 3usize) else {{ return 1 }}
    let Ok(a2) = mp_write_uint(mut ma, a1, 1u64) else {{ return 1 }}
    let Ok(a3) = mp_write_uint(mut ma, a2, 2u64) else {{ return 1 }}
    let Ok(a4) = mp_write_uint(mut ma, a3, 3u64) else {{ return 1 }}
    report("msgpack_validate_enforces_total_max_items", validate_msgpack(ma[0usize..a4], ml).is_err())

    // ChanByteStream close semantics
    let ch: Chan<Vec<u8>> = Chan.bounded(2usize)
    let Ok(mut cs) = ChanByteStream.new(ch, 16usize) else {{ return 1 }}
    cs.close()
    let ch_ok = match cs.try_send("abc".as_bytes()) {{ Err(e) => e == IoError.Closed, _ => false }}
    report("chan_byte_stream_send_after_close_is_closed", ch_ok)
    0
}}
"#,
        prefix_tar = to_slime_bytes(&prefix_tar),
        escape_tar = to_slime_bytes(&escape_tar),
        z_trail = to_slime_bytes(&z_trail),
        nostop = to_slime_bytes(&nostop),
        step_bomb = to_slime_bytes(&step_bomb),
    );
    let t0 = Instant::now();
    let (ok, stdout, stderr) = run_slime_probe("l10_rev_bin_r2", "0.5", &code);
    let elapsed_ms = t0.elapsed().as_millis();
    assert!(ok, "bin probe failed ({elapsed_ms}ms):\nSTDOUT:\n{stdout}\nSTDERR:\n{stderr}");
    let fails: Vec<&str> = stdout.lines().filter(|l| l.starts_with("FAIL:")).collect();
    assert!(fails.is_empty(), "failures:\n{}\nSTDOUT:\n{stdout}", fails.join("\n"));
}
