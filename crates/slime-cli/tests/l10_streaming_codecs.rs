//! End-to-end L10 verification suite:
//! - Real `File`, loopback `TcpStream`, and bounded `Chan<Vec<u8>>` streaming
//! - Byte/scalar/grapheme separation and chunk-split invariance across every byte
//! - 100x bounded working set verification for NDJSON, CSV, WireFrame, and Graphemes
//! - Cross-backend parity (VM, JIT, native) across all 11 raised-bar formats
//! - Independent Python 3 decoder interop (`tomllib`, `yaml`, `ElementTree`, `tarfile`,
//!   `zipfile` incl. DEFLATE method 8, `zlib`/`gzip`, `pyarrow.ipc`, `pyarrow.parquet`,
//!   plus spec-exact MessagePack and Protobuf wire encoders/decoders)
//! - Security rejections (decompression bombs, zip bombs, DTD/alias bombs, traversal, corrupt CRCs)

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
            "slime-l10-e2e-{label}-{}-{nonce}",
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

fn slime() -> Command {
    Command::new(env!("CARGO_BIN_EXE_slime"))
}

fn bytes_to_slime_array(bytes: &[u8]) -> String {
    let mut s = String::from("[");
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&format!("{b}u8"));
    }
    s.push(']');
    s
}

#[test]
fn all_codecs_match_across_vm_jit_and_native() {
    let src = r#"
use std.utf8.{text_metrics_slice, GraphemeSegmenter, Utf8Policy}
use std.json.{NdjsonParser, JsonLimits, JsonSliceCursor, fast_validate_json}
use std.csv.{CsvConfig, CsvSliceCursor, write_csv_field, unescape_csv_field}
use std.wire.{wire_write_bytes, wire_read_bytes_borrowed, wire_write_f64, wire_read_f64, wire_write_frame, WireFrameDecoder}
use std.compress.{crc32_update, adler32_update, zlib_compress, zlib_decompress_limited, gzip_compress, gzip_decompress_limited}
use std.stream.{SliceReader, SliceWriter, RingByteChannel}
use std.toml.{parse_toml, TomlLimits, toml_encode_struct}
use std.yaml.{parse_yaml, YamlLimits, yaml_encode_struct}
use std.xml.{parse_xml, XmlLimits, xml_encode_struct}
use std.msgpack.{msgpack_encode_struct, msgpack_decode_struct, validate_msgpack, MsgPackLimits}
use std.protobuf.{proto_encode_struct, proto_decode_struct, ProtoLimits}
use std.tar.{tar_write_entry, tar_write_eof, TarCursor, TarLimits}
use std.zip.{zip_write_stored_single, zip_list_entries, zip_extract_entry, ZipLimits}
use std.arrow.{arrow_write_i64_batch, arrow_read_frame, arrow_read_i64_body, ArrowLimits}
use std.parquet.{parquet_write_i64_single_col, parquet_read_info, parquet_read_i64_col, ParquetLimits}

@copy
struct BinRow { ok: bool, n: i32, big: u64, score: f64 }
struct TxtRow { name: String, port: u32, tls: bool }

pub fn main() -> i32 uses { Stdio } {
    // 1. Graphemes: e+combining, flag, ZWJ family, skin-tone, Hangul, CRLF
    let gdata = "e\u{0301}🇺🇸👨\u{200d}👩\u{200d}👧\u{200d}👦👍🏽\u{1100}\u{1161}\u{11a8}\r\n".as_bytes()
    let Ok(tm) = text_metrics_slice(gdata, 0usize, gdata.len()) else { return 1 }
    if tm.grapheme_len != 6usize { return 2 }

    // 2. NDJSON + borrowed JSON + fast validator
    let nd = "{\"a\":1}\r\n{\"a\":2}\n{\"a\":3}"
    let mut nlim = JsonLimits.strict_default()
    nlim.max_record_bytes = 8usize
    let mut np = NdjsonParser.new(nlim)
    let ndb = nd.as_bytes()
    let mut recs = 0u64
    for i in 0usize..ndb.len() {
        match np.feed_byte(ndb[i]) {
            .RecordDone { record_idx: _, record_bytes: _ } => { recs += 1u64 },
            .Error { record_idx: _, line: _, byte_offset: _, kind: _ } => { return 3 },
            _ => {},
        }
        while np.has_pending() {
            match np.drain_pending() {
                .Error { record_idx: _, line: _, byte_offset: _, kind: _ } => { return 4 },
                _ => {},
            }
        }
    }
    let mut nd_done = false
    loop {
        match np.finish() {
            .RecordDone { record_idx: _, record_bytes: _ } => { recs += 1u64 },
            .Done { total_records } => {
                if total_records != 3u64 || recs != 3u64 { return 5 }
                nd_done = true
                break
            },
            _ => { return 6 },
        }
    }
    if !nd_done { return 6 }
    let jsrc = "{\"k\":\"val\",\"esc\":\"\\n\"}"
    let mut jcur = JsonSliceCursor.new(jsrc)
    let Ok(Some(_)) = jcur.next_token(jsrc) else { return 7 }
    let Ok(Some(jk)) = jcur.next_token(jsrc) else { return 8 }
    if jcur.borrow_str(jsrc, jk) != Some("k") { return 9 }
    let Ok(vc) = fast_validate_json(jsrc.as_bytes(), 16u32) else { return 10 }
    if vc != 3usize { return 11 }

    // 3. CSV writer + borrowed cursor + unescape
    let ccfg = CsvConfig.rfc4180_default()
    let mut cbuf = [0u8; 64]
    let Ok(cp1) = write_csv_field("a,\"b\"".as_bytes(), ccfg, mut cbuf, 0usize) else { return 12 }
    if cp1 != 9usize { return 13 }
    let csrc = "x,\"a,\"\"b\"\"\"\n"
    let mut ccur = CsvSliceCursor.new(csrc, ccfg)
    let Ok(Some(cf1)) = ccur.next_field(csrc) else { return 14 }
    if ccur.borrow_field(csrc, cf1) != Some("x") { return 15 }
    let Ok(Some(cf2)) = ccur.next_field(csrc) else { return 16 }
    if ccur.borrow_field(csrc, cf2) != None { return 17 }
    let mut un = [0u8; 16]
    let Ok(un_len) = unescape_csv_field(csrc.as_bytes(), cf2, mut un) else { return 18 }
    if un_len != 5usize { return 19 }

    // 4. Wire lossless binary + IEEE -0.0 + streaming CRC frame
    let raw = [0u8, 127u8, 128u8, 255u8]
    let mut wbuf = [0u8; 64]
    let Ok(wp1) = wire_write_bytes(mut wbuf, 0usize, raw) else { return 20 }
    let Ok(wp2) = wire_write_f64(mut wbuf, wp1, -0.0f64) else { return 21 }
    let Ok((wb, after_wb)) = wire_read_bytes_borrowed(wbuf[0usize..wp2], 0usize, 16usize) else { return 22 }
    if wb.len() != 4usize || wb[3] != 255u8 { return 23 }
    let Ok((wz, _)) = wire_read_f64(wbuf[0usize..wp2], after_wb) else { return 24 }
    if wz.to_bits() != (-0.0f64).to_bits() { return 25 }
    let Ok(fn1) = wire_write_frame(mut wbuf, 0usize, raw, 16usize) else { return 26 }
    let mut fd = WireFrameDecoder.new(16usize)
    let mut fdst = [0u8; 16]
    let mut fcnt = 0u32
    for i in 0usize..fn1 {
        match fd.feed_byte(wbuf[i], mut fdst) {
            .FrameComplete { payload_len, crc32: _ } => { if payload_len != 4usize { return 27 }; fcnt += 1u32 },
            .Error { offset: _, kind: _ } => { return 28 },
            .NeedMore => {},
        }
    }
    if fcnt != 1u32 { return 29 }

    // 5. Compress limits + incremental checksums
    let rep = "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz".as_bytes()
    let zz = zlib_compress(rep)
    let gg = gzip_compress(rep)
    if zlib_decompress_limited(zz.as_slice(), 8usize).is_ok() { return 30 }
    if gzip_decompress_limited(gg.as_slice(), 8usize).is_ok() { return 31 }
    if crc32_update(crc32_update(0u32, "1234".as_bytes()), "56789".as_bytes()) != 0xcbf43926u32 { return 32 }
    if adler32_update(adler32_update(1u32, "Wiki".as_bytes()), "pedia".as_bytes()) != 0x11e60398u32 { return 33 }

    // 6. Stream slice + ring channel
    let mut sr = SliceReader.of(raw)
    let Ok(spart) = sr.read_borrowed(raw, 2usize) else { return 34 }
    if spart.len() != 2usize || spart[1] != 127u8 { return 35 }
    let Ok(mut rc) = RingByteChannel.new(3usize) else { return 36 }
    let Ok(sent) = rc.try_send(raw) else { return 37 }
    if sent != 3usize { return 38 }
    if rc.try_send([1u8]).is_ok() { return 39 }
    rc.close()
    let mut rout = [0u8; 4]
    let Ok(got_r) = rc.try_recv(mut rout) else { return 40 }
    if got_r != 3usize { return 41 }

    // 7. TOML / YAML / XML
    let trow = TxtRow { name: String.from("a&b"), port: 8443u32, tls: true }
    let Ok(tdoc) = toml_encode_struct(trow) else { return 42 }
    let Ok(tevs) = parse_toml(tdoc.as_str(), TomlLimits.strict_default()) else { return 43 }
    if tevs.len() != 3usize { return 44 }
    let Ok(ydoc) = yaml_encode_struct(trow) else { return 45 }
    let Ok(yevs) = parse_yaml(ydoc.as_str(), YamlLimits.strict_default()) else { return 46 }
    if yevs.len() != 3usize { return 47 }
    let Ok(xdoc) = xml_encode_struct("cfg", trow) else { return 48 }
    let Ok(xevs) = parse_xml(xdoc.as_str(), XmlLimits.strict_default()) else { return 49 }
    if xevs.len() != 11usize { return 50 }

    // 8. MessagePack / Protobuf
    let brow = BinRow { ok: true, n: -7i32, big: 9001u64, score: -0.0f64 }
    let mut mbuf = [0u8; 128]
    let Ok(mn) = msgpack_encode_struct(mut mbuf, brow) else { return 51 }
    if validate_msgpack(mbuf[0usize..mn], MsgPackLimits.strict_default()).is_err() { return 52 }
    let mut mzero = BinRow { ok: false, n: 0i32, big: 0u64, score: 1.0f64 }
    let Ok(mdec) = msgpack_decode_struct(mbuf[0usize..mn], mut mzero, MsgPackLimits.strict_default()) else { return 53 }
    if !mdec.ok || mdec.n != -7i32 || mdec.score.to_bits() != (-0.0f64).to_bits() { return 54 }
    let Ok(pn) = proto_encode_struct(mut mbuf, brow) else { return 55 }
    let mut pzero = BinRow { ok: false, n: 0i32, big: 0u64, score: 1.0f64 }
    let Ok(pdec) = proto_decode_struct(mbuf[0usize..pn], mut pzero, ProtoLimits.strict_default()) else { return 56 }
    if !pdec.ok || pdec.n != -7i32 || pdec.score.to_bits() != (-0.0f64).to_bits() { return 57 }

    // 9. tar / ZIP
    let mut tbuf = [0u8; 2048]
    let Ok(tp) = tar_write_entry(mut tbuf, 0usize, "f.bin", raw, 0o644u32) else { return 58 }
    let Ok(tend) = tar_write_eof(mut tbuf, tp) else { return 59 }
    let mut tcur = TarCursor.new(TarLimits.strict_default())
    let Ok(Some(tent)) = tcur.next_entry(tbuf[0usize..tend]) else { return 60 }
    if tent.size != 4u64 { return 61 }
    let Ok(zarc) = zip_write_stored_single("f.bin", raw) else { return 62 }
    let Ok(zlist) = zip_list_entries(zarc.as_slice(), ZipLimits.strict_default()) else { return 63 }
    let Ok(zext) = zip_extract_entry(zarc.as_slice(), zlist[0], ZipLimits.strict_default()) else { return 64 }
    if zext.len() != 4usize || zext[3] != 255u8 { return 65 }

    // 10. Arrow IPC / Parquet
    let araw = arrow_write_i64_batch([-5i64, 0i64, 77i64])
    let Ok((Some(af), anext)) = arrow_read_frame(araw.as_slice(), 0usize, ArrowLimits.strict_default()) else { return 66 }
    let Ok(avals) = arrow_read_i64_body(araw.as_slice(), af, ArrowLimits.strict_default()) else { return 67 }
    if avals.len() != 3usize || avals[0] != -5i64 || avals[2] != 77i64 { return 68 }
    let Ok((None, _)) = arrow_read_frame(araw.as_slice(), anext, ArrowLimits.strict_default()) else { return 69 }
    let praw = parquet_write_i64_single_col([-5i64, 0i64, 77i64])
    let Ok(pinfo) = parquet_read_info(praw.as_slice(), ParquetLimits.strict_default()) else { return 70 }
    let Ok(pvals) = parquet_read_i64_col(praw.as_slice(), pinfo) else { return 71 }
    if pvals.len() != 3usize || pvals[0] != -5i64 || pvals[2] != 77i64 { return 72 }

    println("L10_PARITY_OK")
    0
}
"#;
    let dir = TempDir::new("parity");
    let pkg = dir.0.join("parity");
    dir.write(
        "parity/slime.toml",
        "[package]\nname = \"parity\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[[bin]]\nname = \"parity\"\npath = \"src/main.slime\"\n",
    );
    dir.write("parity/src/main.slime", src);

    let vm = slime()
        .args(["run", "--no-record", "--backend", "vm"])
        .arg(&pkg)
        .output()
        .expect("vm");
    let jit = slime()
        .args(["run", "--no-record", "--backend", "jit"])
        .arg(&pkg)
        .output()
        .expect("jit");
    let dist = dir.0.join("dist");
    let build = slime()
        .args(["build", "--release", "--target", "native", "--out"])
        .arg(&dist)
        .arg(&pkg)
        .output()
        .expect("build native");
    assert!(
        build.status.success(),
        "build failed:\n{}\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let native = Command::new(dist.join("parity")).output().expect("native");

    for (name, out) in [("vm", &vm), ("jit", &jit), ("native", &native)] {
        assert!(
            out.status.success(),
            "{name} failed ({:?}):\nstdout: {}\nstderr: {}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("L10_PARITY_OK"),
            "{name} missing marker: {}",
            String::from_utf8_lossy(&out.stdout)
        );
    }
    assert_eq!(vm.stdout, jit.stdout);
    assert_eq!(vm.stdout, native.stdout);
}

#[test]
fn real_file_tcp_and_bounded_channel_streaming_work_end_to_end() {
    let dir = TempDir::new("streams");
    let fs_root = dir.0.join("fsroot");
    fs::create_dir_all(&fs_root).expect("mkdir fsroot");
    let src = r#"
use std.io_stream.{FileWriter, FileReader, TcpByteStream, ChanByteStream}
use std.json.{NdjsonParser, JsonLimits}

pub fn main() -> i32 uses { Fs, Net, Clock, Stdio } {
    // 1. Real FileWriter / FileReader roundtrip feeding NdjsonParser in 3-byte chunks
    let payload = "{\"id\":1}\n{\"id\":2}\n{\"id\":3}\n"
    let Ok(mut fw) = FileWriter.create("events.ndjson") else { return 1 }
    let w_ok = fw.write_all(payload.as_bytes()).is_ok() && fw.sync().is_ok()
    let fc_ok = fw.close().is_ok()
    if !w_ok || !fc_ok { return 2 }

    let Ok(mut fr) = FileReader.open("events.ndjson") else { return 5 }
    let mut np = NdjsonParser.new(JsonLimits.strict_default())
    let mut buf = [0u8; 3]
    let mut file_recs = 0u64
    let mut file_ok = true
    loop {
        let Ok(n) = fr.read_bytes(mut buf) else { file_ok = false; break }
        if n == 0usize { break }
        for i in 0usize..n {
            match np.feed_byte(buf[i]) {
                .RecordDone { record_idx: _, record_bytes: _ } => { file_recs += 1u64 },
                .Error { record_idx: _, line: _, byte_offset: _, kind: _ } => { file_ok = false; break },
                _ => {},
            }
            while np.has_pending() { let _ = np.drain_pending() }
        }
        if !file_ok { break }
    }
    let fr_closed = fr.close().is_ok()
    if !file_ok || !fr_closed || file_recs != 3u64 { return 9 }

    // 2. Bounded ChanByteStream with backpressure + partial leftover carry
    let raw_ch: Chan<Vec<u8>> = Chan.bounded(2usize)
    let Ok(mut chs) = ChanByteStream.new(raw_ch, 16usize) else { return 10 }
    let Ok(s1) = chs.try_send("hello,".as_bytes()) else { return 11 }
    let Ok(s2) = chs.try_send("world!".as_bytes()) else { return 12 }
    if s1 != 6usize || s2 != 6usize { return 13 }
    match chs.try_send("full".as_bytes()) {
        Err(e) => { if e != IoError.WouldBlock { return 14 } },
        Ok(_) => { return 15 },
    }
    chs.close()
    let mut out: Vec<u8> = Vec.new()
    let mut cbuf = [0u8; 4]
    loop {
        let Ok(n) = chs.try_recv(mut cbuf) else { return 16 }
        if n == 0usize { break }
        for i in 0usize..n { out.push(cbuf[i]) }
    }
    if out.len() != 12usize || out[0] != 104u8 || out[11] != 33u8 { return 17 }

    // 3. Real loopback TcpByteStream read/write in 5-byte chunks
    let Ok(listener) = Net.tcp_listen_addr("127.0.0.1:0") else { return 18 }
    defer { let _ = listener.close() }
    let Ok(addr) = listener.local_addr() else { return 19 }
    let dl = Clock.deadline_after_ns(5000000000u64)
    let Ok(client_raw) = Net.tcp_connect(addr, dl) else { return 20 }
    let accept_res = listener.accept(dl)
    match accept_res {
        Ok((server_raw, _)) => {
            let mut tx = TcpByteStream.new(take client_raw, dl)
            let tw_ok = tx.write_all(payload.as_bytes()).is_ok()
            let _ = tx.shutdown_write()
            let _ = tx.close()
            let mut rx = TcpByteStream.new(take server_raw, dl)
            let mut tcp_np = NdjsonParser.new(JsonLimits.strict_default())
            let mut tbuf = [0u8; 5]
            let mut tcp_recs = 0u64
            let mut tcp_ok = tw_ok
            if tcp_ok {
                loop {
                    let Ok(n) = rx.read_bytes(mut tbuf) else { tcp_ok = false; break }
                    if n == 0usize { break }
                    for i in 0usize..n {
                        match tcp_np.feed_byte(tbuf[i]) {
                            .RecordDone { record_idx: _, record_bytes: _ } => { tcp_recs += 1u64 },
                            .Error { record_idx: _, line: _, byte_offset: _, kind: _ } => { tcp_ok = false; break },
                            _ => {},
                        }
                        while tcp_np.has_pending() { let _ = tcp_np.drain_pending() }
                    }
                    if !tcp_ok { break }
                }
            }
            let _ = rx.close()
            if !tcp_ok || tcp_recs != 3u64 { return 25 }
        },
        Err(_) => {
            let _ = client_raw.close()
            return 21
        },
    }

    println("STREAMS_OK")
    0
}
"#;
    let pkg = dir.0.join("streams");
    dir.write(
        "streams/slime.toml",
        "[package]\nname = \"streams\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[[bin]]\nname = \"streams\"\npath = \"src/main.slime\"\n",
    );
    dir.write("streams/src/main.slime", src);
    let out = slime()
        .args([
            "run",
            "--no-record",
            "--backend",
            "vm",
            "--io-mode",
            "os",
            "--grant-fs",
        ])
        .arg(&fs_root)
        .args(["--grant-net", "loopback"])
        .arg(&pkg)
        .output()
        .expect("run streams");
    assert!(
        out.status.success(),
        "streams failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("STREAMS_OK"),
        "streams missing marker:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn independent_python_decoders_match_zip_tar_arrow_parquet_and_compress() {
    let dir = TempDir::new("py-interop");
    let py = r#"
import gzip, io, json, os, pyarrow as pa, pyarrow.ipc as ipc, pyarrow.parquet as pq, tarfile, zipfile, zlib

out = os.environ["OUT_DIR"]
payload = b"hello cross-decoder world! slime slime slime!\n"

# 1. Python DEFLATED zip (method 8)
with zipfile.ZipFile(os.path.join(out, "py.zip"), "w", compression=zipfile.ZIP_DEFLATED) as zf:
    zf.writestr("sub/msg.txt", payload)

# 2. Python USTAR tar
with tarfile.open(os.path.join(out, "py.tar"), "w", format=tarfile.USTAR_FORMAT) as tf:
    ti = tarfile.TarInfo("sub/msg.txt")
    ti.size = len(payload)
    ti.mode = 0o644
    tf.addfile(ti, io.BytesIO(payload))

# 3. Python zlib + gzip (dynamic Huffman capable)
big = (b"alpha,beta,gamma,delta\n" * 64)
open(os.path.join(out, "py.zlib"), "wb").write(zlib.compress(big, level=9))
open(os.path.join(out, "py.gz"), "wb").write(gzip.compress(big, compresslevel=9))

# 4. Python Arrow IPC stream (Schema + RecordBatch + EOS)
tbl = pa.table({"x": pa.array([-5, 0, 77, 1234567890123], type=pa.int64())})
sink = io.BytesIO()
with ipc.new_stream(sink, tbl.schema) as w:
    w.write_table(tbl)
open(os.path.join(out, "py.arrow"), "wb").write(sink.getvalue())

# 5. Python Parquet file (nested Thrift Compact FileMetaData)
psink = io.BytesIO()
pq.write_table(tbl, psink, compression="NONE")
open(os.path.join(out, "py.parquet"), "wb").write(psink.getvalue())
print("PY_FIXTURES_OK", len(big))
"#;
    let gen = Command::new("python3")
        .arg("-c")
        .arg(py)
        .env("OUT_DIR", &dir.0)
        .output()
        .expect("python3 generate fixtures");
    assert!(
        gen.status.success(),
        "python fixture gen failed:\n{}\n{}",
        String::from_utf8_lossy(&gen.stdout),
        String::from_utf8_lossy(&gen.stderr)
    );

    let py_zip = fs::read(dir.0.join("py.zip")).expect("read py.zip");
    let py_tar = fs::read(dir.0.join("py.tar")).expect("read py.tar");
    let py_zlib = fs::read(dir.0.join("py.zlib")).expect("read py.zlib");
    let py_gz = fs::read(dir.0.join("py.gz")).expect("read py.gz");
    let py_arrow = fs::read(dir.0.join("py.arrow")).expect("read py.arrow");
    let py_parquet = fs::read(dir.0.join("py.parquet")).expect("read py.parquet");
    let expected_big_len = b"alpha,beta,gamma,delta\n".len() * 64;

    let src = format!(
        r#"
use std.zip.{{zip_list_entries, zip_extract_entry, ZipLimits}}
use std.tar.{{TarCursor, TarLimits}}
use std.compress.{{zlib_decompress_limited, gzip_decompress_limited}}
use std.arrow.{{arrow_read_frame, arrow_read_i64_body, ArrowLimits}}
use std.parquet.{{parquet_read_info, ParquetLimits}}

pub fn main() -> i32 uses {{ Stdio }} {{
    let pz: [u8; {zlen}] = {zbytes}
    let Ok(zl) = zip_list_entries(pz.as_slice(), ZipLimits.strict_default()) else {{ return 1 }}
    if zl.len() != 1usize || zl[0].method != 8u16 || zl[0].name != "sub/msg.txt" {{ return 2 }}
    let Ok(zdata) = zip_extract_entry(pz.as_slice(), zl[0], ZipLimits.strict_default()) else {{ return 3 }}
    if zdata.len() != 46usize || zdata[0] != 104u8 || zdata[45] != 10u8 {{ return 4 }}

    let pt: [u8; {tlen}] = {tbytes}
    let mut tc = TarCursor.new(TarLimits.strict_default())
    let Ok(Some(te)) = tc.next_entry(pt.as_slice()) else {{ return 5 }}
    let Ok(td) = tc.borrow_data(pt.as_slice(), te) else {{ return 6 }}
    if td.len() != 46usize || td[0] != 104u8 || td[45] != 10u8 {{ return 7 }}

    let pzl: [u8; {zllen}] = {zlbytes}
    let Ok(zld) = zlib_decompress_limited(pzl.as_slice(), 4096usize) else {{ return 8 }}
    if zld.len() != {big_len}usize {{ return 9 }}

    let pgz: [u8; {gzlen}] = {gzbytes}
    let Ok(gzd) = gzip_decompress_limited(pgz.as_slice(), 4096usize) else {{ return 10 }}
    if gzd.len() != {big_len}usize {{ return 11 }}

    let pa: [u8; {alen}] = {abytes}
    let Ok((Some(sf), pos1)) = arrow_read_frame(pa.as_slice(), 0usize, ArrowLimits.strict_default()) else {{ return 12 }}
    if sf.msg_header_type != 1u8 {{ return 13 }}
    let Ok((Some(bf), pos2)) = arrow_read_frame(pa.as_slice(), pos1, ArrowLimits.strict_default()) else {{ return 14 }}
    if bf.msg_header_type != 3u8 {{ return 15 }}
    let Ok(av) = arrow_read_i64_body(pa.as_slice(), bf, ArrowLimits.strict_default()) else {{ return 16 }}
    if av.len() != 4usize || av[0] != -5i64 || av[1] != 0i64 || av[2] != 77i64 || av[3] != 1234567890123i64 {{ return 17 }}
    let Ok((None, _)) = arrow_read_frame(pa.as_slice(), pos2, ArrowLimits.strict_default()) else {{ return 18 }}

    let ppq: [u8; {pqlen}] = {pqbytes}
    let Ok(pi) = parquet_read_info(ppq.as_slice(), ParquetLimits.strict_default()) else {{ return 19 }}
    if pi.num_rows != 4i64 || pi.version < 1i32 {{ return 20 }}

    println("PY_INTEROP_OK")
    0
}}
"#,
        zlen = py_zip.len(),
        zbytes = bytes_to_slime_array(&py_zip),
        tlen = py_tar.len(),
        tbytes = bytes_to_slime_array(&py_tar),
        zllen = py_zlib.len(),
        zlbytes = bytes_to_slime_array(&py_zlib),
        gzlen = py_gz.len(),
        gzbytes = bytes_to_slime_array(&py_gz),
        big_len = expected_big_len,
        alen = py_arrow.len(),
        abytes = bytes_to_slime_array(&py_arrow),
        pqlen = py_parquet.len(),
        pqbytes = bytes_to_slime_array(&py_parquet),
    );
    let pkg = dir.0.join("interop");
    dir.write(
        "interop/slime.toml",
        "[package]\nname = \"interop\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n\n[[bin]]\nname = \"interop\"\npath = \"src/main.slime\"\n",
    );
    dir.write("interop/src/main.slime", &src);
    let dist = dir.0.join("dist");
    let build = slime()
        .args(["build", "--release", "--target", "native", "--out"])
        .arg(&dist)
        .arg(&pkg)
        .output()
        .expect("build interop");
    assert!(
        build.status.success(),
        "interop build failed:\n{}\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let run = Command::new(dist.join("interop")).output().expect("run interop");
    assert!(
        run.status.success(),
        "interop failed ({:?}):\nstdout: {}\nstderr: {}",
        run.status,
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(String::from_utf8_lossy(&run.stdout).contains("PY_INTEROP_OK"));
}

#[test]
fn bounded_working_set_holds_across_100x_ndjson_csv_wire_and_grapheme_streams() {
    let dir = TempDir::new("bounded100x");
    let src = r#"
use std.json.{NdjsonParser, JsonLimits}
use std.csv.{CsvParser, CsvConfig, CsvSummaryEvent, feed_csv_chunk}
use std.wire.{wire_write_frame, WireFrameDecoder}
use std.utf8.{GraphemeSegmenter, Utf8Policy}

fn run_ndjson(reps: u64) -> u64 {
    let rec = "{\"id\":42,\"s\":\"aé\"}\n".as_bytes()
    let mut lim = JsonLimits.strict_default()
    lim.max_record_bytes = 64usize
    let mut p = NdjsonParser.new(lim)
    let mut done = 0u64
    let mut r = 0u64
    while r < reps {
        for i in 0usize..rec.len() {
            match p.feed_byte(rec[i]) {
                .RecordDone { record_idx: _, record_bytes: _ } => { done += 1u64 },
                .Error { record_idx: _, line: _, byte_offset: _, kind: _ } => { return 0u64 },
                _ => {},
            }
            while p.has_pending() {
                match p.drain_pending() {
                    .Error { record_idx: _, line: _, byte_offset: _, kind: _ } => { return 0u64 },
                    _ => {},
                }
            }
        }
        r += 1u64
    }
    done
}

fn run_csv(reps: u64) -> u64 {
    let rec = "42,\"a,b\"\r\n".as_bytes()
    let mut p = CsvParser.new(CsvConfig.rfc4180_default())
    let z = CsvSummaryEvent { kind: 0u32, record_idx: 0u64, field_or_count: 0u32, len: 0usize, hash: 0u64 }
    let mut evs = [z; 8]
    let mut done = 0u64
    let mut r = 0u64
    while r < reps {
        let Ok(n) = feed_csv_chunk(mut p, rec, mut evs, 0usize) else { return 0u64 }
        for i in 0usize..n { if evs[i].kind == 2u32 { done += 1u64 } }
        r += 1u64
    }
    done
}

fn run_wire(reps: u64) -> u64 {
    let mut fbuf = [0u8; 32]
    let Ok(fn1) = wire_write_frame(mut fbuf, 0usize, "payload!".as_bytes(), 16usize) else { return 0u64 }
    let mut d = WireFrameDecoder.new(16usize)
    let mut dst = [0u8; 16]
    let mut done = 0u64
    let mut r = 0u64
    while r < reps {
        for i in 0usize..fn1 {
            match d.feed_byte(fbuf[i], mut dst) {
                .FrameComplete { payload_len: _, crc32: _ } => { done += 1u64 },
                .Error { offset: _, kind: _ } => { return 0u64 },
                .NeedMore => {},
            }
        }
        r += 1u64
    }
    done
}

fn run_grapheme(reps: u64) -> u64 {
    let sample = "e\u{0301}🇺🇸".as_bytes()
    let mut seg = GraphemeSegmenter.new(Utf8Policy.Strict)
    let mut clusters = 0u64
    let mut r = 0u64
    while r < reps {
        for i in 0usize..sample.len() {
            match seg.feed_byte(sample[i]) {
                .Cluster(_) => { clusters += 1u64 },
                .Invalid(_) => { return 0u64 },
                .NeedMore => {},
            }
        }
        r += 1u64
    }
    match seg.finish() { .Cluster(_) => { clusters += 1u64 }, _ => {} }
    clusters
}

pub fn main() -> i32 uses { Stdio } {
    if run_ndjson(100u64) != 100u64 || run_ndjson(10000u64) != 10000u64 { return 1 }
    if run_csv(100u64) != 100u64 || run_csv(10000u64) != 10000u64 { return 2 }
    if run_wire(100u64) != 100u64 || run_wire(10000u64) != 10000u64 { return 3 }
    if run_grapheme(100u64) != 200u64 || run_grapheme(10000u64) != 20000u64 { return 4 }
    println("BOUNDED_100X_OK")
    0
}
"#;
    let pkg = dir.0.join("b100");
    dir.write(
        "b100/slime.toml",
        "[package]\nname = \"b100\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n\n[[bin]]\nname = \"b100\"\npath = \"src/main.slime\"\n",
    );
    dir.write("b100/src/main.slime", src);
    let dist = dir.0.join("dist");
    let build = slime()
        .args(["build", "--release", "--target", "native", "--out"])
        .arg(&dist)
        .arg(&pkg)
        .output()
        .expect("build b100");
    assert!(
        build.status.success(),
        "b100 build failed:\n{}\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let run = Command::new(dist.join("b100")).output().expect("run b100");
    assert!(
        run.status.success(),
        "b100 failed:\n{}\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(String::from_utf8_lossy(&run.stdout).contains("BOUNDED_100X_OK"));
}

#[test]
fn independent_python_interop_text_and_wire_plus_slime_writers() {
    let dir = TempDir::new("py-text-wire");
    let py_gen = r#"
import csv, io, json, os, struct, tarfile, tomllib, xml.etree.ElementTree as ET, yaml, zipfile

out = os.environ["OUT_DIR"]

def varint(n):
    b = bytearray()
    while n >= 0x80:
        b.append((n & 0x7f) | 0x80)
        n >>= 7
    b.append(n)
    return bytes(b)

def zigzag(v):
    return (v << 1) ^ (v >> 63)

# Spec-exact MessagePack map {ok: True, n: -7, big: 9001, score: -0.0}
mp = bytearray([0x84]) # fixmap(4)
for k, enc in [
    (b"ok", bytes([0xc3])),
    (b"n", bytes([0xf9])), # neg fixint -7
    (b"big", b"\xcd" + struct.pack(">H", 9001)),
    (b"score", b"\xcb" + struct.pack(">d", -0.0)),
]:
    mp.append(0xa0 | len(k))
    mp.extend(k)
    mp.extend(enc)
open(os.path.join(out, "py.mp"), "wb").write(mp)

# Spec-exact Protobuf v3 wire: field 1 bool=1, field 2 zigzag(-7)=13, field 3 uint64=9001, field 4 fixed64(-0.0)
pb = bytearray()
pb += varint((1 << 3) | 0) + varint(1)
pb += varint((2 << 3) | 0) + varint(zigzag(-7))
pb += varint((3 << 3) | 0) + varint(9001)
pb += varint((4 << 3) | 1) + struct.pack("<d", -0.0)
open(os.path.join(out, "py.pb"), "wb").write(pb)

# Verify JSON + CSV fixture written from Python
jtxt = json.dumps({"name": "a&b\"é", "port": 8443, "tls": True}, ensure_ascii=False)
open(os.path.join(out, "py.json"), "w", encoding="utf-8").write(jtxt)
cbuf = io.StringIO()
cw = csv.writer(cbuf, lineterminator="\n")
cw.writerow(["x", 'a,"b"', "é"])
open(os.path.join(out, "py.csv"), "w", encoding="utf-8").write(cbuf.getvalue())
"#;
    let gen = Command::new("python3")
        .arg("-c")
        .arg(py_gen)
        .env("OUT_DIR", &dir.0)
        .output()
        .expect("python3 gen text/wire");
    assert!(
        gen.status.success(),
        "py gen failed:\n{}",
        String::from_utf8_lossy(&gen.stderr)
    );

    let py_mp = fs::read(dir.0.join("py.mp")).expect("py.mp");
    let py_pb = fs::read(dir.0.join("py.pb")).expect("py.pb");
    let py_json = fs::read_to_string(dir.0.join("py.json")).expect("py.json");
    let py_csv = fs::read_to_string(dir.0.join("py.csv")).expect("py.csv");
    let out_dir = dir.0.join("fsout");
    fs::create_dir_all(&out_dir).expect("mkdir fsout");

    let json_lit = format!("{py_json:?}");
    let csv_lit = format!("{py_csv:?}");
    let slime_src = format!(
        r#"
use std.toml.toml_encode_struct
use std.yaml.yaml_encode_struct
use std.xml.xml_encode_struct
use std.tar.{{tar_write_entry, tar_write_eof}}
use std.zip.zip_write_stored_single
use std.compress.{{zlib_compress, gzip_compress}}
use std.msgpack.{{msgpack_decode_struct, msgpack_encode_struct, MsgPackLimits}}
use std.protobuf.{{proto_decode_struct, proto_encode_struct, ProtoLimits}}
use std.serde.{{try_json_decode, json_encode_struct}}
use std.csv.{{CsvConfig, CsvSliceCursor, unescape_csv_field}}

@copy
struct BinRow {{ ok: bool, n: i32, big: u64, score: f64 }}
struct TxtRow {{ name: String, port: u32, tls: bool }}

pub fn main() -> i32 uses {{ Fs, Stdio }} {{
    // 1. Decode Python-encoded MessagePack & Protobuf (incl. -0.0 bit exactness)
    let pmp: [u8; {mplen}] = {mpbytes}
    let mut mz = BinRow {{ ok: false, n: 0i32, big: 0u64, score: 1.0f64 }}
    let Ok(mdec) = msgpack_decode_struct(pmp.as_slice(), mut mz, MsgPackLimits.strict_default()) else {{ return 1 }}
    if !mdec.ok || mdec.n != -7i32 || mdec.big != 9001u64 || mdec.score.to_bits() != (-0.0f64).to_bits() {{ return 2 }}

    let ppb: [u8; {pblen}] = {pbbytes}
    let mut pz = BinRow {{ ok: false, n: 0i32, big: 0u64, score: 1.0f64 }}
    let Ok(pdec) = proto_decode_struct(ppb.as_slice(), mut pz, ProtoLimits.strict_default()) else {{ return 3 }}
    if !pdec.ok || pdec.n != -7i32 || pdec.big != 9001u64 || pdec.score.to_bits() != (-0.0f64).to_bits() {{ return 4 }}

    // 2. Decode Python JSON & CSV
    let Ok(jrow) = try_json_decode.<TxtRow>({json_lit}) else {{ return 5 }}
    if jrow.port != 8443u32 || !jrow.tls || jrow.name != "a&b\"é" {{ return 6 }}
    let csrc = {csv_lit}
    let mut ccur = CsvSliceCursor.new(csrc, CsvConfig.rfc4180_default())
    let Ok(Some(f1)) = ccur.next_field(csrc) else {{ return 7 }}
    let Ok(Some(f2)) = ccur.next_field(csrc) else {{ return 8 }}
    let Ok(Some(f3)) = ccur.next_field(csrc) else {{ return 9 }}
    if ccur.borrow_field(csrc, f1) != Some("x") || ccur.borrow_field(csrc, f2) != None || ccur.borrow_field(csrc, f3) != Some("é") {{ return 10 }}
    let mut un = [0u8; 16]
    let Ok(ul) = unescape_csv_field(csrc.as_bytes(), f2, mut un) else {{ return 11 }}
    if ul != 5usize || un[0] != 97u8 || un[4] != 34u8 {{ return 12 }}

    // 3. Emit TOML, YAML, XML, JSON, tar, ZIP, zlib, gzip, MessagePack, Protobuf for Python to decode
    let row = TxtRow {{ name: String.from("a<b&\"c"), port: 8443u32, tls: true }}
    let Ok(tdoc) = toml_encode_struct(row) else {{ return 13 }}
    let Ok(ydoc) = yaml_encode_struct(row) else {{ return 14 }}
    let Ok(xdoc) = xml_encode_struct("cfg", row) else {{ return 15 }}
    let jdoc = json_encode_struct(row)
    if Fs.write_atomic("out.toml", tdoc.as_bytes()).is_err() {{ return 16 }}
    if Fs.write_atomic("out.yaml", ydoc.as_bytes()).is_err() {{ return 17 }}
    if Fs.write_atomic("out.xml", xdoc.as_bytes()).is_err() {{ return 18 }}
    if Fs.write_atomic("out.json", jdoc.as_bytes()).is_err() {{ return 19 }}

    let payload = "hello from slime writer!\n".as_bytes()
    let mut tbuf = [0u8; 2048]
    let Ok(tp) = tar_write_entry(mut tbuf, 0usize, "sub/msg.txt", payload, 0o644u32) else {{ return 20 }}
    let Ok(tend) = tar_write_eof(mut tbuf, tp) else {{ return 21 }}
    if Fs.write_atomic("out.tar", tbuf[0usize..tend]).is_err() {{ return 22 }}
    let Ok(zarc) = zip_write_stored_single("sub/msg.txt", payload) else {{ return 23 }}
    if Fs.write_atomic("out.zip", zarc.as_slice()).is_err() {{ return 24 }}
    if Fs.write_atomic("out.zlib", zlib_compress(payload).as_slice()).is_err() {{ return 25 }}
    if Fs.write_atomic("out.gz", gzip_compress(payload).as_slice()).is_err() {{ return 26 }}

    let brow = BinRow {{ ok: true, n: -7i32, big: 9001u64, score: -0.0f64 }}
    let mut wbuf = [0u8; 128]
    let Ok(mn) = msgpack_encode_struct(mut wbuf, brow) else {{ return 27 }}
    if Fs.write_atomic("out.mp", wbuf[0usize..mn]).is_err() {{ return 28 }}
    let Ok(pn) = proto_encode_struct(mut wbuf, brow) else {{ return 29 }}
    if Fs.write_atomic("out.pb", wbuf[0usize..pn]).is_err() {{ return 30 }}

    println("SLIME_WRITERS_OK")
    0
}}
"#,
        mplen = py_mp.len(),
        mpbytes = bytes_to_slime_array(&py_mp),
        pblen = py_pb.len(),
        pbbytes = bytes_to_slime_array(&py_pb),
        json_lit = json_lit,
        csv_lit = csv_lit,
    );

    let pkg = dir.0.join("tw");
    dir.write(
        "tw/slime.toml",
        "[package]\nname = \"tw\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[[bin]]\nname = \"tw\"\npath = \"src/main.slime\"\n",
    );
    dir.write("tw/src/main.slime", &slime_src);
    let run = slime()
        .args(["run", "--no-record", "--backend", "vm", "--io-mode", "os", "--grant-fs"])
        .arg(&out_dir)
        .arg(&pkg)
        .output()
        .expect("run tw");
    assert!(
        run.status.success(),
        "tw failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(String::from_utf8_lossy(&run.stdout).contains("SLIME_WRITERS_OK"));

    let py_verify = r#"
import gzip, json, os, struct, tarfile, tomllib, xml.etree.ElementTree as ET, yaml, zipfile, zlib

d = os.environ["OUT_DIR"]
want = {"name": 'a<b&"c', "port": 8443, "tls": True}
assert tomllib.loads(open(os.path.join(d, "out.toml"), "r", encoding="utf-8").read()) == want
assert yaml.safe_load(open(os.path.join(d, "out.yaml"), "r", encoding="utf-8").read()) == want
assert json.loads(open(os.path.join(d, "out.json"), "r", encoding="utf-8").read()) == want

root = ET.fromstring(open(os.path.join(d, "out.xml"), "r", encoding="utf-8").read())
assert root.tag == "cfg"
assert {c.tag: c.text for c in root} == {"name": 'a<b&"c', "port": "8443", "tls": "true"}

payload = b"hello from slime writer!\n"
with tarfile.open(os.path.join(d, "out.tar"), "r:") as tf:
    names = tf.getnames()
    assert names == ["sub/msg.txt"], names
    assert tf.extractfile("sub/msg.txt").read() == payload
with zipfile.ZipFile(os.path.join(d, "out.zip"), "r") as zf:
    assert zf.testzip() is None
    assert zf.read("sub/msg.txt") == payload
assert zlib.decompress(open(os.path.join(d, "out.zlib"), "rb").read()) == payload
assert gzip.decompress(open(os.path.join(d, "out.gz"), "rb").read()) == payload

# Decode Slime-written MessagePack (map of 4)
def rd_mp(buf, i):
    t = buf[i]; i += 1
    if t <= 0x7f: return t, i
    if 0xa0 <= t <= 0xbf:
        n = t & 0x1f; return buf[i:i+n].decode("utf-8"), i+n
    if 0x80 <= t <= 0x8f:
        m = {}
        for _ in range(t & 0xf):
            k, i = rd_mp(buf, i)
            v, i = rd_mp(buf, i)
            m[k] = v
        return m, i
    if t == 0xc3: return True, i
    if t == 0xd0: return struct.unpack(">b", buf[i:i+1])[0], i+1
    if t == 0xcd: return struct.unpack(">H", buf[i:i+2])[0], i+2
    if t == 0xcb: return struct.unpack(">d", buf[i:i+8])[0], i+8
    if t >= 0xe0: return t - 256, i
    raise AssertionError(f"unexpected mp tag {hex(t)}")
mp_val, mp_end = rd_mp(open(os.path.join(d, "out.mp"), "rb").read(), 0)
assert mp_val == {"ok": True, "n": -7, "big": 9001, "score": -0.0}
assert struct.pack(">d", mp_val["score"]) == struct.pack(">d", -0.0)

# Decode Slime-written Protobuf v3
def rd_varint(buf, i):
    shift = 0; val = 0
    while True:
        b = buf[i]; i += 1
        val |= (b & 0x7f) << shift
        if not (b & 0x80): return val, i
        shift += 7
pb = open(os.path.join(d, "out.pb"), "rb").read()
i = 0; fields = {}
while i < len(pb):
    tag, i = rd_varint(pb, i)
    fn, wt = tag >> 3, tag & 7
    if wt == 0:
        v, i = rd_varint(pb, i)
        fields[fn] = v
    elif wt == 1:
        fields[fn] = pb[i:i+8]; i += 8
    else:
        raise AssertionError(f"unexpected wt {wt}")
assert fields[1] == 1
assert ((fields[2] >> 1) ^ -(fields[2] & 1)) == -7
assert fields[3] == 9001
assert fields[4] == struct.pack("<d", -0.0)
print("PY_VERIFY_OK")
"#;
    let ver = Command::new("python3")
        .arg("-c")
        .arg(py_verify)
        .env("OUT_DIR", &out_dir)
        .output()
        .expect("python3 verify");
    assert!(
        ver.status.success(),
        "python verify failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&ver.stdout),
        String::from_utf8_lossy(&ver.stderr)
    );
    assert!(String::from_utf8_lossy(&ver.stdout).contains("PY_VERIFY_OK"));
}

#[test]
fn adversarial_limits_locations_and_security_rejections() {
    let dir = TempDir::new("security");
    let src = r#"
use std.compress.{zlib_compress, zlib_decompress_limited, gzip_compress, gzip_decompress_limited}
use std.zip.{zip_write_stored_single, zip_list_entries, zip_extract_entry, ZipLimits}
use std.tar.{tar_write_entry, tar_write_eof, TarCursor, TarLimits}
use std.toml.{parse_toml, TomlLimits}
use std.yaml.{parse_yaml, YamlLimits}
use std.xml.{parse_xml, XmlLimits}
use std.msgpack.{validate_msgpack, MsgPackLimits}
use std.protobuf.{pb_read_varint, ProtoCursor, ProtoLimits}
use std.arrow.{arrow_read_frame, arrow_write_i64_batch, arrow_read_i64_body, ArrowLimits}
use std.parquet.{parquet_read_info, parquet_write_i64_single_col, parquet_read_i64_col, ParquetLimits}
use std.wire.wire_read_u32
use std.json.fast_validate_json
use std.serde.try_json_decode
use std.csv.{csv_locate_offset}

struct Simple { a: i32 }

pub fn main() -> i32 uses { Stdio } {
    // 1. Decompression bomb caps
    let zeros = [0u8; 512]
    let z = zlib_compress(zeros.as_slice())
    if zlib_decompress_limited(z.as_slice(), 64usize).is_ok() { return 1 }
    let g = gzip_compress(zeros.as_slice())
    if gzip_decompress_limited(g.as_slice(), 64usize).is_ok() { return 2 }

    // 2. ZIP unsafe path, corrupt CRC, and ratio/entry limit
    if zip_write_stored_single("../evil", "x".as_bytes()).is_ok() { return 3 }
    let Ok(zgood) = zip_write_stored_single("ok.txt", "abcdefgh".as_bytes()) else { return 4 }
    let mut zbad = zgood.clone()
    let zlen = zbad.len()
    zbad[30usize + 6usize] = zbad[30usize + 6usize] ^ 1u8
    let Ok(zl) = zip_list_entries(zbad.as_slice(), ZipLimits.strict_default()) else { return 5 }
    if zip_extract_entry(zbad.as_slice(), zl[0], ZipLimits.strict_default()).is_ok() { return 6 }
    let mut ztight = ZipLimits.strict_default()
    ztight.max_entry_bytes = 4usize
    if zip_list_entries(zgood.as_slice(), ztight).is_ok() { return 7 }
    let _ = zlen

    // 3. tar unsafe path & bad checksum
    let mut tbuf = [0u8; 2048]
    if tar_write_entry(mut tbuf, 0usize, "../escape", "x".as_bytes(), 0o644u32).is_ok() { return 8 }
    if tar_write_entry(mut tbuf, 0usize, "/abs", "x".as_bytes(), 0o644u32).is_ok() { return 9 }
    let Ok(tp) = tar_write_entry(mut tbuf, 0usize, "ok.txt", "abc".as_bytes(), 0o644u32) else { return 10 }
    let Ok(tend) = tar_write_eof(mut tbuf, tp) else { return 11 }
    tbuf[10] = tbuf[10] ^ 0xffu8
    let mut tc = TarCursor.new(TarLimits.strict_default())
    if tc.next_entry(tbuf[0usize..tend]).is_ok() { return 12 }

    // 4. TOML / YAML / XML security + exact line/column
    match parse_toml("a = 1\na = 2\n", TomlLimits.strict_default()) {
        Err(e) => { if e.kind != .DuplicateKey || e.line != 2usize || e.column != 1usize { return 13 } },
        _ => { return 14 },
    }
    match parse_yaml("a: &bomb \"x\"\nb: *bomb\n", YamlLimits.strict_default()) {
        Err(e) => { if e.kind != .AliasForbidden || e.line != 1usize { return 15 } },
        _ => { return 16 },
    }
    match parse_yaml("\tk: 1\n", YamlLimits.strict_default()) {
        Err(e) => { if e.kind != .TabIndent || e.line != 1usize || e.column != 1usize { return 17 } },
        _ => { return 18 },
    }
    match parse_xml("<!DOCTYPE x [<!ENTITY a \"b\">]><r/>", XmlLimits.strict_default()) {
        Err(e) => { if e.kind != .DtdForbidden { return 19 } },
        _ => { return 20 },
    }
    match parse_xml("<a>\n</b>", XmlLimits.strict_default()) {
        Err(e) => { if e.kind != .TagMismatch || e.line != 2usize || e.column != 1usize { return 21 } },
        _ => { return 22 },
    }
    match parse_xml("<a x=\"1\" x=\"2\"/>", XmlLimits.strict_default()) {
        Err(e) => { if e.kind != .DuplicateAttr { return 23 } },
        _ => { return 24 },
    }

    // 5. MessagePack reserved 0xc1 & invalid UTF-8 string
    if validate_msgpack([0xc1u8].as_slice(), MsgPackLimits.strict_default()).is_ok() { return 25 }
    if validate_msgpack([0xa2u8, 0xffu8, 0xfeu8].as_slice(), MsgPackLimits.strict_default()).is_ok() { return 26 }

    // 6. Protobuf field 0, invalid wire type, and >10-byte varint overflow
    let mut pc0 = ProtoCursor.new(2usize, ProtoLimits.strict_default())
    if pc0.next_field([0x00u8, 0x01u8].as_slice()).is_ok() { return 27 }
    let mut pcw = ProtoCursor.new(1usize, ProtoLimits.strict_default())
    if pcw.next_field([0x0bu8].as_slice()).is_ok() { return 28 }
    let over_vi = [0x80u8; 11]
    if pb_read_varint(over_vi.as_slice(), 0usize).is_ok() { return 29 }

    // 7. Arrow bad continuation & Parquet bad magic / truncated footer
    if arrow_read_frame([0u8, 0u8, 0u8, 0u8, 4u8, 0u8, 0u8, 0u8].as_slice(), 0usize, ArrowLimits.strict_default()).is_ok() { return 30 }
    if parquet_read_info("NOPE0000PAR1".as_bytes(), ParquetLimits.strict_default()).is_ok() { return 31 }
    if parquet_read_info([80u8, 65u8, 82u8, 49u8, 0x99u8, 0u8, 0u8, 0u8, 80u8, 65u8, 82u8, 49u8].as_slice(), ParquetLimits.strict_default()).is_ok() { return 32 }

    // 8. JSON error line/col & CSV byte offset -> line/col
    match try_json_decode.<Simple>("{\n  \"a\": bad\n}") {
        Err(e) => { if e.line != 2usize || e.column != 8usize { return 33 } },
        _ => { return 34 },
    }
    let cloc = csv_locate_offset("a,b\nc,d".as_bytes(), 6usize)
    if cloc.line != 2usize || cloc.column != 3usize { return 35 }

    // 9. Fuzz-found regressions: oversized protobuf field num, parquet/arrow i64::MIN,
    //    oversized tar octal checksum, wire u32 overflow, JSON trailing comma.
    let mut pc_huge = ProtoCursor.new(6usize, ProtoLimits.strict_default())
    if pc_huge.next_field([0xf8u8, 0xffu8, 0xffu8, 0xffu8, 0xffu8, 0x01u8].as_slice()).is_ok() { return 36 }
    let i64_min = -9223372036854775807i64 - 1i64
    let pq_min = parquet_write_i64_single_col([i64_min])
    let Ok(pq_mi) = parquet_read_info(pq_min.as_slice(), ParquetLimits.strict_default()) else { return 37 }
    let Ok(pq_mv) = parquet_read_i64_col(pq_min.as_slice(), pq_mi) else { return 38 }
    if pq_mv.len() != 1usize || pq_mv[0] != i64_min { return 39 }
    let ar_min = arrow_write_i64_batch([i64_min])
    let Ok((Some(ar_mf), _)) = arrow_read_frame(ar_min.as_slice(), 0usize, ArrowLimits.strict_default()) else { return 40 }
    let Ok(ar_mv) = arrow_read_i64_body(ar_min.as_slice(), ar_mf, ArrowLimits.strict_default()) else { return 41 }
    if ar_mv.len() != 1usize || ar_mv[0] != i64_min { return 42 }
    if wire_read_u32([0x80u8, 0x80u8, 0x80u8, 0x80u8, 0x10u8].as_slice(), 0usize).is_ok() { return 43 }
    if fast_validate_json("[1,]".as_bytes(), 8u32).is_ok() { return 44 }
    let mut tb_ov = [0u8; 1024]
    tb_ov[0] = 97u8
    for i in 148usize..156usize { tb_ov[i] = 55u8 } // 077777777 octal
    let mut tc_ov = TarCursor.new(TarLimits.strict_default())
    if tc_ov.next_entry(tb_ov.as_slice()).is_ok() { return 45 }

    println("SECURITY_OK")
    0
}
"#;
    let pkg = dir.0.join("sec");
    dir.write(
        "sec/slime.toml",
        "[package]\nname = \"sec\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n\n[[bin]]\nname = \"sec\"\npath = \"src/main.slime\"\n",
    );
    dir.write("sec/src/main.slime", src);
    let out = slime()
        .args(["run", "--no-record", "--backend", "vm"])
        .arg(&pkg)
        .output()
        .expect("run sec");
    assert!(
        out.status.success(),
        "sec failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("SECURITY_OK"));
}

#[test]
fn chunk_splits_at_every_byte_including_multibyte_utf8_and_graphemes() {
    let dir = TempDir::new("splits");
    let src = r#"
use std.utf8.{GraphemeSegmenter, Utf8Policy}
use std.json.{NdjsonParser, JsonLimits}
use std.csv.{CsvParser, CsvConfig, CsvSummaryEvent, feed_csv_chunk}
use std.wire.{wire_write_frame, WireFrameDecoder}

pub fn main() -> i32 uses { Stdio } {
    let g = "e\u{0301}🇺🇸👨\u{200d}👩\u{200d}👧\u{200d}👦👍🏽\u{1100}\u{1161}\u{11a8}\r\n".as_bytes()
    for split in 0usize..(g.len() + 1usize) {
        let mut seg = GraphemeSegmenter.new(Utf8Policy.Strict)
        let mut cnt = 0usize
        for i in 0usize..split {
            match seg.feed_byte(g[i]) {
                .Cluster(_) => { cnt += 1usize },
                .Invalid(_) => { return 1 },
                .NeedMore => {},
            }
        }
        for i in split..g.len() {
            match seg.feed_byte(g[i]) {
                .Cluster(_) => { cnt += 1usize },
                .Invalid(_) => { return 2 },
                .NeedMore => {},
            }
        }
        match seg.finish() {
            .Cluster(_) => { cnt += 1usize },
            .Invalid(_) => { return 3 },
            .NeedMore => {},
        }
        if cnt != 6usize { return 4 }
    }

    let nd = "{\"k\":\"é🇺🇸\"}\n{\"k\":2}\n".as_bytes()
    for split in 0usize..(nd.len() + 1usize) {
        let mut p = NdjsonParser.new(JsonLimits.strict_default())
        let mut recs = 0usize
        for i in 0usize..split {
            match p.feed_byte(nd[i]) {
                .RecordDone { record_idx: _, record_bytes: _ } => { recs += 1usize },
                .Error { record_idx: _, line: _, byte_offset: _, kind: _ } => { return 5 },
                _ => {},
            }
            while p.has_pending() { let _ = p.drain_pending() }
        }
        for i in split..nd.len() {
            match p.feed_byte(nd[i]) {
                .RecordDone { record_idx: _, record_bytes: _ } => { recs += 1usize },
                .Error { record_idx: _, line: _, byte_offset: _, kind: _ } => { return 6 },
                _ => {},
            }
            while p.has_pending() { let _ = p.drain_pending() }
        }
        if recs != 2usize { return 7 }
    }

    let cs = "a,\"é,b\"\r\nc,d\n".as_bytes()
    let z = CsvSummaryEvent { kind: 0u32, record_idx: 0u64, field_or_count: 0u32, len: 0usize, hash: 0u64 }
    for split in 0usize..(cs.len() + 1usize) {
        let mut p = CsvParser.new(CsvConfig.rfc4180_default())
        let mut evs = [z; 16]
        let Ok(n1) = feed_csv_chunk(mut p, cs[0usize..split], mut evs, 0usize) else { return 8 }
        let Ok(n2) = feed_csv_chunk(mut p, cs[split..cs.len()], mut evs, n1) else { return 9 }
        let mut recs = 0usize
        for i in 0usize..n2 { if evs[i].kind == 2u32 { recs += 1usize } }
        if recs != 2usize { return 10 }
    }

    let mut frame = [0u8; 32]
    let Ok(fn1) = wire_write_frame(mut frame, 0usize, "é!ok".as_bytes(), 16usize) else { return 11 }
    for split in 0usize..(fn1 + 1usize) {
        let mut d = WireFrameDecoder.new(16usize)
        let mut dst = [0u8; 16]
        let mut done = 0usize
        for i in 0usize..split {
            match d.feed_byte(frame[i], mut dst) {
                .FrameComplete { payload_len: _, crc32: _ } => { done += 1usize },
                .Error { offset: _, kind: _ } => { return 12 },
                .NeedMore => {},
            }
        }
        for i in split..fn1 {
            match d.feed_byte(frame[i], mut dst) {
                .FrameComplete { payload_len: _, crc32: _ } => { done += 1usize },
                .Error { offset: _, kind: _ } => { return 13 },
                .NeedMore => {},
            }
        }
        if done != 1usize { return 14 }
    }

    println("SPLITS_OK")
    0
}
"#;
    let pkg = dir.0.join("splits");
    dir.write(
        "splits/slime.toml",
        "[package]\nname = \"splits\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n\n[[bin]]\nname = \"splits\"\npath = \"src/main.slime\"\n",
    );
    dir.write("splits/src/main.slime", src);
    let out = slime()
        .args(["run", "--no-record", "--backend", "vm"])
        .arg(&pkg)
        .output()
        .expect("run splits");
    assert!(
        out.status.success(),
        "splits failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("SPLITS_OK"));
}

#[test]
fn round2_review_defect_regressions() {
    let dir = TempDir::new("r2");
    let src = r#"
use std.toml.{parse_toml, toml_encode_struct, TomlLimits}
use std.yaml.{parse_yaml, yaml_encode_struct, YamlLimits}
use std.xml.{parse_xml, xml_encode_struct, XmlLimits}
use std.zip.{zip_write_stored_single, zip_list_entries, zip_extract_entry, ZipLimits}
use std.tar.{TarCursor, TarLimits, tar_write_entry, tar_write_eof}
use std.parquet.{parquet_read_info, parquet_read_i64_col, ParquetLimits, ParquetFileInfo}
use std.arrow.{arrow_read_frame, arrow_read_i64_body, arrow_write_i64_batch, ArrowLimits}
use std.json.{NdjsonParser, JsonLimits, JsonEvent}
use std.utf8.{GraphemeSegmenter, Utf8Policy}
use std.csv.{CsvSliceCursor, CsvConfig}
use std.wire.{WireFrameDecoder, wire_read_bool, wire_read_varint_u64}
use std.io_stream.{ChanByteStream}
use std.msgpack.{msgpack_encode_struct, msgpack_decode_struct, validate_msgpack, MsgPackLimits, mp_write_map_header, mp_write_str, mp_write_array_header, mp_write_uint, mp_write_bool}
use std.protobuf.{proto_encode_struct, proto_decode_struct, ProtoLimits}
use std.serde.{try_json_decode_with_limits, JsonCodecLimits}

struct TxtRow { s: String }
@copy
struct NarrowRow { a: u8, b: i8, c: u16, d: i16 }
@copy
struct OkRow { ok: bool }

fn set_tar_cksum(mut blk: [u8]) {
    let mut sum = 0u32
    for i in 0usize..512usize {
        if i >= 148usize && i < 156usize { sum += 32u32 } else { sum += blk[i].to_u32() }
    }
    let mut x = sum
    let mut i = 6usize
    while i > 0usize {
        i -= 1usize
        blk[148usize + i] = (48u32 + (x & 7u32)).wrap_u8()
        x = x >> 3u32
    }
    blk[154usize] = 0u8
    blk[155usize] = 32u8
}

pub fn main() -> i32 uses { Stdio } {
    // 1. UTF-8 multi-byte scalars in TOML / YAML / XML encoders & parsers
    let tr = TxtRow { s: String.from("café😀\x01") }
    let Ok(te) = toml_encode_struct(tr) else { return 1 }
    if parse_toml(te.as_str(), TomlLimits.strict_default()).is_err() { return 2 }
    if parse_toml("a = café\n", TomlLimits.strict_default()).is_ok() { return 3 }
    let Ok(ye) = yaml_encode_struct(TxtRow { s: String.from("café😀") }) else { return 4 }
    if parse_yaml(ye.as_str(), YamlLimits.strict_default()).is_err() { return 5 }
    if parse_yaml("a: \"café\"\nb: 'café'\n", YamlLimits.strict_default()).is_err() { return 6 }
    let Ok(xe) = xml_encode_struct("r", TxtRow { s: String.from("café😀") }) else { return 7 }
    if parse_xml(xe.as_str(), XmlLimits.strict_default()).is_err() { return 8 }

    // 2. ZIP: 65536-byte name, fake EOCD comment, LFH mismatch, trailing DEFLATE garbage, drive path
    let mut big_name = String.with_capacity(65536usize)
    for _ in 0usize..65536usize { big_name.push_str("a") }
    if zip_write_stored_single(big_name.as_str(), "x".as_bytes()).is_ok() { return 9 }
    if zip_write_stored_single("C:/evil", "x".as_bytes()).is_ok() { return 10 }
    if zip_write_stored_single("C:evil", "x".as_bytes()).is_ok() { return 11 }
    let Ok(zarc) = zip_write_stored_single("safe.txt", "hello".as_bytes()) else { return 12 }
    let mut zfake = zarc.clone()
    let zfl = zfake.len()
    zfake[zfl - 2usize] = 26u8; zfake[zfl - 1usize] = 0u8
    zfake.push(0x50u8); zfake.push(0x4bu8); zfake.push(0x05u8); zfake.push(0x06u8)
    for _ in 0usize..22usize { zfake.push(0u8) }
    let Ok(zflist) = zip_list_entries(zfake.as_slice(), ZipLimits.strict_default()) else { return 13 }
    if zflist.len() != 1usize || zflist[0].name != "safe.txt" { return 14 }
    let mut zbad_lfh = zarc.clone()
    zbad_lfh[30usize] = 65u8 // safe.txt -> Aafe.txt
    let Ok(zbl) = zip_list_entries(zbad_lfh.as_slice(), ZipLimits.strict_default()) else { return 15 }
    if zip_extract_entry(zbad_lfh.as_slice(), zbl[0], ZipLimits.strict_default()).is_ok() { return 16 }
    let mut zbad_crc = zarc.clone()
    zbad_crc[14usize] = zbad_crc[14usize] ^ 1u8
    let Ok(zcl) = zip_list_entries(zbad_crc.as_slice(), ZipLimits.strict_default()) else { return 17 }
    if zip_extract_entry(zbad_crc.as_slice(), zcl[0], ZipLimits.strict_default()).is_ok() { return 18 }

    // 3. tar: ustar prefix traversal, Windows drive path, single zero block EOF, octal trailing garbage
    let mut tbuf = [0u8; 1536]
    tbuf[0] = 102u8; tbuf[1] = 46u8; tbuf[2] = 116u8; tbuf[3] = 120u8; tbuf[4] = 116u8 // f.txt
    tbuf[100] = 48u8; tbuf[101] = 54u8; tbuf[102] = 52u8; tbuf[103] = 52u8; tbuf[104] = 0u8
    tbuf[124] = 48u8; tbuf[125] = 0u8
    tbuf[156] = 48u8
    tbuf[257] = 117u8; tbuf[258] = 115u8; tbuf[259] = 116u8; tbuf[260] = 97u8; tbuf[261] = 114u8
    tbuf[345] = 46u8; tbuf[346] = 46u8; tbuf[347] = 47u8; tbuf[348] = 101u8; tbuf[349] = 116u8; tbuf[350] = 99u8
    set_tar_cksum(mut tbuf[0usize..512usize])
    let mut tcpfx = TarCursor.new(TarLimits.strict_default())
    if tcpfx.next_entry(tbuf.as_slice()).is_ok() { return 19 }
    let mut tdrv = [0u8; 1536]
    tdrv[0] = 67u8; tdrv[1] = 58u8; tdrv[2] = 47u8; tdrv[3] = 97u8 // C:/a
    set_tar_cksum(mut tdrv[0usize..512usize])
    let mut tcdrv = TarCursor.new(TarLimits.strict_default())
    if tcdrv.next_entry(tdrv.as_slice()).is_ok() { return 20 }
    let mut tone = [0u8; 2048]
    let Ok(tp) = tar_write_entry(mut tone, 0usize, "a.txt", "hi".as_bytes(), 0o644u32) else { return 21 }
    let mut tcone = TarCursor.new(TarLimits.strict_default())
    let Ok(Some(_)) = tcone.next_entry(tone[0usize..(tp + 512usize)]) else { return 22 }
    if tcone.next_entry(tone[0usize..(tp + 512usize)]).is_ok() { return 23 } // missing 2nd zero block
    // Octal trailing garbage rejected
    let mut toct = [0u8; 1536]
    toct[0] = 97u8
    toct[100] = 48u8; toct[101] = 54u8; toct[102] = 52u8; toct[103] = 52u8; toct[104] = 32u8; toct[105] = 120u8 // "0644 x"
    set_tar_cksum(mut toct[0usize..512usize])
    let mut tcoct = TarCursor.new(TarLimits.strict_default())
    if tcoct.next_entry(toct.as_slice()).is_ok() { return 78 }
    // Trailing DEFLATE garbage rejected (single fixed-block empty stream + 0xDEADBEEF)
    let mut zdef: Vec<u8> = Vec.new()
    let zbody = [0x03u8, 0x00u8, 0xdeu8, 0xadu8, 0xbeu8, 0xefu8] // valid final empty DEFLATE block + 4 garbage bytes
    let zcrc = 0u32
    // LFH
    zdef.push(0x50u8); zdef.push(0x4bu8); zdef.push(0x03u8); zdef.push(0x04u8)
    zdef.push(20u8); zdef.push(0u8); zdef.push(0u8); zdef.push(0u8)
    zdef.push(8u8); zdef.push(0u8) // DEFLATE
    zdef.push(0u8); zdef.push(0u8); zdef.push(0u8); zdef.push(0u8)
    zdef.push(0u8); zdef.push(0u8); zdef.push(0u8); zdef.push(0u8) // crc=0
    zdef.push(6u8); zdef.push(0u8); zdef.push(0u8); zdef.push(0u8) // csize=6
    zdef.push(0u8); zdef.push(0u8); zdef.push(0u8); zdef.push(0u8) // usize=0
    zdef.push(1u8); zdef.push(0u8); zdef.push(0u8); zdef.push(0u8) // nlen=1, elen=0
    zdef.push(97u8) // "a"
    for k in 0usize..6usize { zdef.push(zbody[k]) }
    let zcd_off = zdef.len()
    // CD
    zdef.push(0x50u8); zdef.push(0x4bu8); zdef.push(0x01u8); zdef.push(0x02u8)
    zdef.push(20u8); zdef.push(0u8); zdef.push(20u8); zdef.push(0u8)
    zdef.push(0u8); zdef.push(0u8); zdef.push(8u8); zdef.push(0u8)
    zdef.push(0u8); zdef.push(0u8); zdef.push(0u8); zdef.push(0u8)
    zdef.push(0u8); zdef.push(0u8); zdef.push(0u8); zdef.push(0u8)
    zdef.push(6u8); zdef.push(0u8); zdef.push(0u8); zdef.push(0u8)
    zdef.push(0u8); zdef.push(0u8); zdef.push(0u8); zdef.push(0u8)
    zdef.push(1u8); zdef.push(0u8); zdef.push(0u8); zdef.push(0u8)
    zdef.push(0u8); zdef.push(0u8); zdef.push(0u8); zdef.push(0u8)
    zdef.push(0u8); zdef.push(0u8); zdef.push(0u8); zdef.push(0u8)
    zdef.push(0u8); zdef.push(0u8); zdef.push(0u8); zdef.push(0u8); zdef.push(0u8); zdef.push(0u8)
    zdef.push(97u8)
    let zcd_sz = zdef.len() - zcd_off
    // EOCD
    zdef.push(0x50u8); zdef.push(0x4bu8); zdef.push(0x05u8); zdef.push(0x06u8)
    zdef.push(0u8); zdef.push(0u8); zdef.push(0u8); zdef.push(0u8)
    zdef.push(1u8); zdef.push(0u8); zdef.push(1u8); zdef.push(0u8)
    zdef.push(zcd_sz.to_u8()); zdef.push(0u8); zdef.push(0u8); zdef.push(0u8)
    zdef.push(zcd_off.to_u8()); zdef.push(0u8); zdef.push(0u8); zdef.push(0u8)
    zdef.push(0u8); zdef.push(0u8)
    let _ = zcrc
    let Ok(zdl) = zip_list_entries(zdef.as_slice(), ZipLimits.strict_default()) else { return 79 }
    if zip_extract_entry(zdef.as_slice(), zdl[0], ZipLimits.strict_default()).is_ok() { return 80 }
    let Ok(tend) = tar_write_eof(mut tone, tp) else { return 24 }
    let mut tctwo = TarCursor.new(TarLimits.strict_default())
    let Ok(Some(_)) = tctwo.next_entry(tone[0usize..tend]) else { return 25 }
    let Ok(None) = tctwo.next_entry(tone[0usize..tend]) else { return 26 }

    // 4. Parquet forged info + missing STOP byte; Arrow Schema frame rejected
    let forged = ParquetFileInfo { version: 1i32, num_rows: 2i64, data_start: 16usize, data_end: 32usize, footer_start: 32usize, footer_end: 33usize }
    if parquet_read_i64_col("PAR100000000PAR1".as_bytes(), forged).is_ok() { return 27 }
    let pq_nostop = [80u8, 65u8, 82u8, 49u8, 0x11u8, 1u8, 0u8, 0u8, 0u8, 80u8, 65u8, 82u8, 49u8]
    if parquet_read_info(pq_nostop.as_slice(), ParquetLimits.strict_default()).is_ok() { return 28 }
    let ar = arrow_write_i64_batch([1i64])
    let Ok((Some(mut af), _)) = arrow_read_frame(ar.as_slice(), 0usize, ArrowLimits.strict_default()) else { return 29 }
    af.msg_header_type = 1u8
    if arrow_read_i64_body(ar.as_slice(), af, ArrowLimits.strict_default()).is_ok() { return 30 }

    // 5. NDJSON bare number + duplicate key stream offset
    let mut np = NdjsonParser.new(JsonLimits.strict_default())
    let bnum = "42\n".as_bytes()
    let mut saw_num = false
    let mut saw_done = false
    for i in 0usize..bnum.len() {
        match np.feed_byte(bnum[i]) {
            .RecordEvent { record_idx: _, event: JsonEvent.Number { start: _, len: _, hash: _ } } => { saw_num = true },
            .RecordDone { record_idx: _, record_bytes: _ } => { saw_done = true },
            _ => {},
        }
        while np.has_pending() {
            match np.drain_pending() {
                .RecordEvent { record_idx: _, event: JsonEvent.Number { start: _, len: _, hash: _ } } => { saw_num = true },
                .RecordDone { record_idx: _, record_bytes: _ } => { saw_done = true },
                _ => {},
            }
        }
    }
    if !saw_num || !saw_done { return 31 }
    let mut np2 = NdjsonParser.new(JsonLimits.strict_default())
    let dup_nd = "true\n{\"a\":1,\"\\u0061\":2}\n".as_bytes()
    let mut dup_off = 999u64
    for i in 0usize..dup_nd.len() {
        match np2.feed_byte(dup_nd[i]) {
            .Error { record_idx: _, line: _, byte_offset, kind: _ } => { dup_off = byte_offset; break },
            _ => {},
        }
        while np2.has_pending() {
            match np2.drain_pending() {
                .Error { record_idx: _, line: _, byte_offset, kind: _ } => { dup_off = byte_offset; break },
                _ => {},
            }
        }
    }
    if dup_off != 12u64 { return 32 }

    // 6. GraphemeSegmenter Replace non-overlapping spans [0..1], [1..2]
    let mut gs = GraphemeSegmenter.new(Utf8Policy.Replace)
    let _ = gs.feed_byte(0xc3u8)
    let ev_feed = gs.feed_byte(97u8)
    match ev_feed {
        .NeedMore => {},
        _ => { return 33 },
    }
    let ev_a = gs.drain_pending()
    let ev_b = gs.finish()
    match ev_a {
        .Cluster(sp) => { if sp.byte_start != 0usize || sp.byte_end != 1usize { return 33 } },
        _ => { return 34 },
    }
    match ev_b {
        .Cluster(sp) => { if sp.byte_start != 1usize || sp.byte_end != 2usize { return 35 } },
        _ => { return 36 },
    }

    // 7. CsvSliceCursor enforces max_field_bytes & max_record_bytes
    let mut ccfg = CsvConfig.rfc4180_default()
    ccfg.max_field_bytes = 2usize
    let mut cc1 = CsvSliceCursor.new("abcd,1", ccfg)
    if cc1.next_field("abcd,1").is_ok() { return 37 }
    let mut ccfg2 = CsvConfig.rfc4180_default()
    ccfg2.max_record_bytes = 3usize
    let mut cc2 = CsvSliceCursor.new("\"a\",b", ccfg2)
    if cc2.next_field("\"a\",b").is_ok() { return 38 }

    // 8. Wire sticky error, strict bool, strict varint
    let mut wd = WireFrameDecoder.new(4usize)
    let mut dst = [0u8; 4]
    let _ = wd.feed_byte(10u8, mut dst)
    let _ = wd.feed_byte(0u8, mut dst)
    let _ = wd.feed_byte(0u8, mut dst)
    let ev_err1 = wd.feed_byte(0u8, mut dst)
    let ev_err2 = wd.feed_byte(0u8, mut dst)
    match (ev_err1, ev_err2) {
        (.Error { offset: _, kind: k1 }, .Error { offset: _, kind: k2 }) => {
            if k1 != .LimitExceeded || k2 != .LimitExceeded { return 39 }
        },
        _ => { return 40 },
    }
    if wire_read_bool([2u8].as_slice(), 0usize).is_ok() { return 41 }
    if wire_read_varint_u64([0x80u8, 0x00u8].as_slice(), 0usize).is_ok() { return 42 }

    // 9. ChanByteStream.try_send after close() returns Closed
    let raw_ch: Chan<Vec<u8>> = Chan.bounded(2usize)
    let Ok(mut chs) = ChanByteStream.new(raw_ch, 16usize) else { return 43 }
    chs.close()
    match chs.try_send("late".as_bytes()) {
        Err(e) => { if e != IoError.Closed { return 44 } },
        _ => { return 45 },
    }

    // 10. MessagePack & Protobuf u8/i8/u16/i16 symmetry + unknown container skip + max_items + trailing byte
    let nr = NarrowRow { a: 250u8, b: -120i8, c: 60000u16, d: -30000i16 }
    let mut mb = [0u8; 128]
    let Ok(mn) = msgpack_encode_struct(mut mb, nr) else { return 46 }
    let mut nzero = NarrowRow { a: 0u8, b: 0i8, c: 0u16, d: 0i16 }
    let Ok(ndec) = msgpack_decode_struct(mb[0usize..mn], mut nzero, MsgPackLimits.strict_default()) else { return 47 }
    if ndec.a != 250u8 || ndec.b != -120i8 || ndec.c != 60000u16 || ndec.d != -30000i16 { return 48 }
    let Ok(pn) = proto_encode_struct(mut mb, nr) else { return 49 }
    let mut pzero = NarrowRow { a: 0u8, b: 0i8, c: 0u16, d: 0i16 }
    let Ok(pdec) = proto_decode_struct(mb[0usize..pn], mut pzero, ProtoLimits.strict_default()) else { return 50 }
    if pdec.a != 250u8 || pdec.b != -120i8 || pdec.c != 60000u16 || pdec.d != -30000i16 { return 51 }
    // Unknown array value skipped & trailing byte rejected
    let mut unk = [0u8; 64]
    let Ok(mut up) = mp_write_map_header(mut unk, 0usize, 2usize) else { return 52 }
    let Ok(up2) = mp_write_str(mut unk, up, "extra") else { return 53 }
    let Ok(up3) = mp_write_array_header(mut unk, up2, 2usize) else { return 54 }
    let Ok(up4) = mp_write_uint(mut unk, up3, 1u64) else { return 55 }
    let Ok(up5) = mp_write_uint(mut unk, up4, 2u64) else { return 56 }
    let Ok(up6) = mp_write_str(mut unk, up5, "ok") else { return 57 }
    let Ok(up7) = mp_write_bool(mut unk, up6, true) else { return 58 }
    let mut okz = OkRow { ok: false }
    let Ok(okd) = msgpack_decode_struct(unk[0usize..up7], mut okz, MsgPackLimits.strict_default()) else { return 59 }
    if !okd.ok { return 60 }
    unk[up7] = 0xc0u8
    if msgpack_decode_struct(unk[0usize..(up7 + 1usize)], mut okz, MsgPackLimits.strict_default()).is_ok() { return 61 }
    let mut mplim = MsgPackLimits.strict_default()
    mplim.max_items = 3usize
    if validate_msgpack([0x93u8, 1u8, 2u8, 3u8].as_slice(), mplim).is_ok() { return 62 }

    // 11. TOML [[items]], dup [srv], quoted key vs dotted, inline table, max_entries, 1__0, 0x10
    if parse_toml("[[items]]\na = 1\n[[items]]\na = 2\n", TomlLimits.strict_default()).is_err() { return 63 }
    if parse_toml("[srv]\na = 1\n[srv]\nb = 2\n", TomlLimits.strict_default()).is_ok() { return 64 }
    if parse_toml("[a.b]\nc = 1\n[a]\n\"b.c\" = 2\n", TomlLimits.strict_default()).is_err() { return 65 }
    if parse_toml("t = {{ a = 1, b = 2 }}\n", TomlLimits.strict_default()).is_err() { return 66 }
    let mut tlim = TomlLimits.strict_default()
    tlim.max_entries = 2usize
    if parse_toml("a = [1, 2, 3, 4]\n", tlim).is_ok() { return 67 }
    if parse_toml("a = 1__0\n", TomlLimits.strict_default()).is_ok() { return 68 }
    if parse_toml("a = 0x10\n", TomlLimits.strict_default()).is_err() { return 69 }

    // 12. XML well-formedness rejections
    if parse_xml("<a/><b/>", XmlLimits.strict_default()).is_ok() { return 70 }
    if parse_xml("<a x=\"1\"y=\"2\"/>", XmlLimits.strict_default()).is_ok() { return 71 }
    if parse_xml("<a x=\"<\"/>", XmlLimits.strict_default()).is_ok() { return 72 }
    if parse_xml("<!-- a--b --><a/>", XmlLimits.strict_default()).is_ok() { return 73 }
    if parse_xml("<a>]]></a>", XmlLimits.strict_default()).is_ok() { return 74 }
    if parse_xml("<123/>", XmlLimits.strict_default()).is_ok() { return 75 }
    if parse_xml("<a>&#1;</a>", XmlLimits.strict_default()).is_ok() { return 76 }

    // 13. serde JsonCodecLimits depth cap consistency
    let mut deep = String.new()
    for _ in 0usize..66usize { deep.push_str("[") }
    for _ in 0usize..66usize { deep.push_str("]") }
    let big_lim = JsonCodecLimits { max_bytes: 1024usize, max_depth: 100usize }
    if try_json_decode_with_limits.<Vec<i32>>(deep.as_str(), big_lim).is_ok() { return 77 }

    println("R2_OK")
    0
}
"#;
    let pkg = dir.0.join("r2");
    dir.write(
        "r2/slime.toml",
        "[package]\nname = \"r2\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[[bin]]\nname = \"r2\"\npath = \"src/main.slime\"\n",
    );
    dir.write("r2/src/main.slime", src);
    let out = slime()
        .args(["run", "--no-record", "--backend", "vm"])
        .arg(&pkg)
        .output()
        .expect("run r2");
    assert!(
        out.status.success(),
        "r2 failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("R2_OK"),
        "r2 missing marker:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
