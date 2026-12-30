//! Standalone adversarial, cross-backend (VM/JIT/native), and host-oracle
//! verification for the L09 everyday stdlib modules.

use std::fs;
use std::process::Command;

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn run_slime_all_backends(label: &str, src: &str) -> String {
    let dir = std::env::temp_dir().join(format!("slime_l09_deep_{label}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    let path = dir.join("main.slime");
    fs::write(&path, src).expect("write test program");

    let mut first_stdout = None;
    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime_bin())
            .args(["run"])
            .arg(&path)
            .args(["--no-record", "--backend", backend])
            .output()
            .expect("run slime");
        assert!(
            out.status.success(),
            "{label} failed on {backend} (exit {:?}):\nstdout:\n{}\nstderr:\n{}",
            out.status.code(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        if let Some(ref expected) = first_stdout {
            assert_eq!(expected, &stdout, "{label}: backend parity mismatch on {backend}");
        } else {
            first_stdout = Some(stdout);
        }
    }
    let _ = fs::remove_dir_all(&dir);
    first_stdout.unwrap_or_default()
}

fn fmt_u8_array(bytes: &[u8]) -> String {
    let items: Vec<String> = bytes.iter().map(|b| format!("{b}u8")).collect();
    format!("[{}]", items.join(", "))
}

fn py_siphash24(k0: u64, k1: u64, data: &[u8]) -> u64 {
    let script = r#"
import struct, sys
k0 = int(sys.argv[1], 16)
k1 = int(sys.argv[2], 16)
data = bytes.fromhex(sys.argv[3])
M = (1 << 64) - 1
def rotl(x, b): return ((x << b) | (x >> (64 - b))) & M
def sipround(v0, v1, v2, v3):
    v0 = (v0 + v1) & M; v1 = rotl(v1, 13); v1 ^= v0; v0 = rotl(v0, 32)
    v2 = (v2 + v3) & M; v3 = rotl(v3, 16); v3 ^= v2
    v0 = (v0 + v3) & M; v3 = rotl(v3, 21); v3 ^= v0
    v2 = (v2 + v1) & M; v1 = rotl(v1, 17); v1 ^= v2; v2 = rotl(v2, 32)
    return v0, v1, v2, v3
v0 = k0 ^ 0x736f6d6570736575
v1 = k1 ^ 0x646f72616e646f6d
v2 = k0 ^ 0x6c7967656e657261
v3 = k1 ^ 0x7465646279746573
b = (len(data) & 0xff) << 56
full = len(data) // 8
for i in range(full):
    m = int.from_bytes(data[i*8:i*8+8], "little")
    v3 ^= m
    v0,v1,v2,v3 = sipround(v0,v1,v2,v3)
    v0,v1,v2,v3 = sipround(v0,v1,v2,v3)
    v0 ^= m
tail = data[full*8:]
for i, byte in enumerate(tail):
    b |= byte << (8 * i)
v3 ^= b
v0,v1,v2,v3 = sipround(v0,v1,v2,v3)
v0,v1,v2,v3 = sipround(v0,v1,v2,v3)
v0 ^= b
v2 ^= 0xff
for _ in range(4):
    v0,v1,v2,v3 = sipround(v0,v1,v2,v3)
print(v0 ^ v1 ^ v2 ^ v3)
"#;
    let hex: String = data.iter().map(|b| format!("{b:02x}")).collect();
    let out = Command::new("python3")
        .args(["-c", script, &format!("{k0:x}"), &format!("{k1:x}"), &hex])
        .output()
        .expect("python3 siphash24");
    assert!(out.status.success(), "python siphash failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().parse::<u64>().expect("u64 hash")
}

#[test]
fn hash_siphash24_matches_reference_across_block_boundaries() {
    let k0 = 0x0706_0504_0302_0100u64;
    let k1 = 0x0f0e_0d0c_0b0a_0908u64;
    let mut checks = String::new();
    for len in [0usize, 1, 7, 8, 9, 15, 16, 63, 64] {
        let data: Vec<u8> = (0..len).map(|i| i as u8).collect();
        let expected = py_siphash24(k0, k1, &data);
        if len == 0 {
            checks.push_str(&format!(
                "    let e{len}: [u8; 0] = []\n    assert siphash24(k0, k1, e{len}.as_slice()) == {expected}u64\n"
            ));
        } else {
            checks.push_str(&format!(
                "    let m{len}: [u8; {len}] = {}\n    assert siphash24(k0, k1, m{len}.as_slice()) == {expected}u64\n",
                fmt_u8_array(&data)
            ));
        }
    }
    let src = format!(
        "use std.hash.{{siphash24}}\npub fn main() {{\n    let k0 = {k0}u64\n    let k1 = {k1}u64\n{checks}    println(\"ok\")\n}}\n"
    );
    assert_eq!(run_slime_all_backends("siphash", &src), "ok\n");
}

fn py_compress(mode: &str, data: &[u8]) -> (Vec<u8>, u32, u32) {
    let hex: String = data.iter().map(|b| format!("{b:02x}")).collect();
    let script = r#"
import gzip, sys, zlib
mode = sys.argv[1]
data = bytes.fromhex(sys.argv[2])
if mode == "zlib":
    comp = zlib.compress(data, level=9)
elif mode == "zlib_stored":
    co = zlib.compressobj(level=0)
    comp = co.compress(data) + co.flush()
elif mode == "gzip":
    comp = gzip.compress(data, mtime=0)
else:
    raise ValueError(mode)
print(comp.hex(), zlib.crc32(data) & 0xffffffff, zlib.adler32(data) & 0xffffffff)
"#;
    let out = Command::new("python3")
        .args(["-c", script, mode, &hex])
        .output()
        .expect("python3 compress");
    assert!(out.status.success(), "python compress failed: {}", String::from_utf8_lossy(&out.stderr));
    let s = String::from_utf8_lossy(&out.stdout);
    let mut parts = s.split_whitespace();
    let h = parts.next().expect("hex");
    let crc = parts.next().expect("crc").parse::<u32>().expect("crc u32");
    let adl = parts.next().expect("adler").parse::<u32>().expect("adler u32");
    let bytes = (0..h.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&h[i..i + 2], 16).expect("byte"))
        .collect();
    (bytes, crc, adl)
}

#[test]
fn compress_interoperates_with_python_zlib_and_gzip_and_rejects_corruption() {
    // Repetitive + varied payload large enough that Python zlib emits dynamic Huffman (BTYPE=2).
    let mut payload = Vec::new();
    for i in 0..40 {
        payload.extend_from_slice(format!("line {i}: alpha beta gamma alpha beta delta!\n").as_bytes());
    }
    let (z_dyn, crc, adl) = py_compress("zlib", &payload);
    let (z_stored, _, _) = py_compress("zlib_stored", b"stored block check 0123456789");
    let (gz_dyn, _, _) = py_compress("gzip", &payload);

    let mut bad_crc = gz_dyn.clone();
    *bad_crc.last_mut().expect("non-empty") ^= 0x55;
    let mut bad_adler = z_dyn.clone();
    *bad_adler.last_mut().expect("non-empty") ^= 0xaa;
    let mut bad_hdr = z_dyn.clone();
    bad_hdr[0] = 0x79;
    // Truncated gzip with FNAME flag set and no NUL terminator.
    let bad_gz_fname: Vec<u8> = vec![
        0x1f, 0x8b, 0x08, 0x08, 0, 0, 0, 0, 0, 0xff, b'a', b'b', b'c', b'd', b'e', b'f', b'g', b'h',
    ];
    // Corrupt gzip with FEXTRA overflowing length.
    let bad_gz_xlen: Vec<u8> = vec![
        0x1f, 0x8b, 0x08, 0x04, 0, 0, 0, 0, 0, 0xff, 0xff, 0x7f, 0, 0, 0, 0, 0, 0,
    ];

    let src = format!(
        r#"
use std.compress.{{
    adler32, crc32, deflate_decompress, gzip_compress, gzip_decompress,
    zlib_compress, zlib_decompress,
}}

fn eq_bytes(a: [u8], b: [u8]) -> bool {{
    if a.len() != b.len() {{ return false }}
    let mut i = 0usize
    while i < a.len() {{
        if a[i] != b[i] {{ return false }}
        i += 1usize
    }}
    true
}}

pub fn main() {{
    let payload: [u8; {plen}] = {pbytes}
    let z_dyn: [u8; {zlen}] = {zbytes}
    let z_stored: [u8; {zslen}] = {zsbytes}
    let stored_expect: [u8; 29] = {sexpect}
    let gz_dyn: [u8; {glen}] = {gbytes}
    let bad_crc: [u8; {bclen}] = {bcbytes}
    let bad_adler: [u8; {balen}] = {babytes}
    let bad_hdr: [u8; {bhlen}] = {bhbytes}
    let bad_gz_fname: [u8; {bflen}] = {bfbytes}
    let bad_gz_xlen: [u8; {bxlen}] = {bxbytes}

    assert crc32(payload.as_slice()) == {crc}u32
    assert adler32(payload.as_slice()) == {adl}u32

    let Ok(out_zd) = zlib_decompress(z_dyn.as_slice()) else {{ assert false; return }}
    assert eq_bytes(out_zd.as_slice(), payload.as_slice())

    let Ok(out_zs) = zlib_decompress(z_stored.as_slice()) else {{ assert false; return }}
    assert eq_bytes(out_zs.as_slice(), stored_expect.as_slice())

    let Ok(out_gd) = gzip_decompress(gz_dyn.as_slice()) else {{ assert false; return }}
    assert eq_bytes(out_gd.as_slice(), payload.as_slice())

    let empty: [u8; 0] = []
    let z_empty = zlib_compress(empty.as_slice())
    let Ok(rt_empty) = zlib_decompress(z_empty.as_slice()) else {{ assert false; return }}
    assert rt_empty.len() == 0usize

    let z_ours = zlib_compress(payload.as_slice())
    assert z_ours.len() < payload.len()
    let Ok(rt_z) = zlib_decompress(z_ours.as_slice()) else {{ assert false; return }}
    assert eq_bytes(rt_z.as_slice(), payload.as_slice())

    let g_ours = gzip_compress(payload.as_slice())
    let Ok(rt_g) = gzip_decompress(g_ours.as_slice()) else {{ assert false; return }}
    assert eq_bytes(rt_g.as_slice(), payload.as_slice())

    assert gzip_decompress(bad_crc.as_slice()).is_err()
    assert zlib_decompress(bad_adler.as_slice()).is_err()
    assert zlib_decompress(bad_hdr.as_slice()).is_err()
    assert gzip_decompress(bad_gz_fname.as_slice()).is_err()
    assert gzip_decompress(bad_gz_xlen.as_slice()).is_err()
    assert deflate_decompress(empty.as_slice()).is_err()
    assert zlib_decompress(z_dyn[0usize..5usize]).is_err()
    // Reserved BTYPE=11.
    let bad_btype: [u8; 1] = [0x07u8]
    assert deflate_decompress(bad_btype.as_slice()).is_err()
    // Back-reference beyond output start (distance > len).
    let bad_dist: [u8; 4] = [0x03u8, 0x02u8, 0x00u8, 0x00u8]
    assert deflate_decompress(bad_dist.as_slice()).is_err()

    // Print Slime-compressed hex lengths/checksums for Python decode verification below.
    println("ok")
}}
"#,
        plen = payload.len(),
        pbytes = fmt_u8_array(&payload),
        zlen = z_dyn.len(),
        zbytes = fmt_u8_array(&z_dyn),
        zslen = z_stored.len(),
        zsbytes = fmt_u8_array(&z_stored),
        sexpect = fmt_u8_array(b"stored block check 0123456789"),
        glen = gz_dyn.len(),
        gbytes = fmt_u8_array(&gz_dyn),
        bclen = bad_crc.len(),
        bcbytes = fmt_u8_array(&bad_crc),
        balen = bad_adler.len(),
        babytes = fmt_u8_array(&bad_adler),
        bhlen = bad_hdr.len(),
        bhbytes = fmt_u8_array(&bad_hdr),
        bflen = bad_gz_fname.len(),
        bfbytes = fmt_u8_array(&bad_gz_fname),
        bxlen = bad_gz_xlen.len(),
        bxbytes = fmt_u8_array(&bad_gz_xlen),
        crc = crc,
        adl = adl,
    );
    assert_eq!(run_slime_all_backends("compress_interop", &src), "ok\n");

    // Reverse direction: Slime compresses zlib & gzip -> Python decodes and compares byte-for-byte.
    let emit_src = format!(
        r#"
use std.compress.{{gzip_compress, zlib_compress}}

fn dump(label: str, data: [u8]) {{
    print(label)
    let mut i = 0usize
    while i < data.len() {{
        print(" ")
        print(data[i])
        i += 1usize
    }}
    println("")
}}

pub fn main() {{
    let payload: [u8; {plen}] = {pbytes}
    let z = zlib_compress(payload.as_slice())
    let g = gzip_compress(payload.as_slice())
    dump("Z", z.as_slice())
    dump("G", g.as_slice())
}}
"#,
        plen = payload.len(),
        pbytes = fmt_u8_array(&payload),
    );
    let dumped = run_slime_all_backends("compress_emit", &emit_src);
    let mut z_out = Vec::new();
    let mut g_out = Vec::new();
    for line in dumped.lines() {
        let mut parts = line.split_whitespace();
        let tag = parts.next().unwrap_or("");
        let bytes: Vec<u8> = parts.map(|p| p.parse::<u8>().expect("u8")).collect();
        if tag == "Z" { z_out = bytes; }
        else if tag == "G" { g_out = bytes; }
    }
    let zhex: String = z_out.iter().map(|b| format!("{b:02x}")).collect();
    let ghex: String = g_out.iter().map(|b| format!("{b:02x}")).collect();
    let phex: String = payload.iter().map(|b| format!("{b:02x}")).collect();
    let verify = Command::new("python3")
        .args([
            "-c",
            "import gzip,sys,zlib; p=bytes.fromhex(sys.argv[1]); assert zlib.decompress(bytes.fromhex(sys.argv[2]))==p; assert gzip.decompress(bytes.fromhex(sys.argv[3]))==p; print('py_ok')",
            &phex,
            &zhex,
            &ghex,
        ])
        .output()
        .expect("python verify reverse");
    assert!(
        verify.status.success() && String::from_utf8_lossy(&verify.stdout).trim() == "py_ok",
        "python failed decoding Slime zlib/gzip: {}",
        String::from_utf8_lossy(&verify.stderr)
    );
}

#[test]
fn collections_model_check_across_all_backends() {
    let src = r#"
use std.bitset.{BitSet}
use std.graph.{Graph}
use std.interner.{Interner}
use std.ordered_map.{OrderedMap, omap_get, omap_insert, omap_keys, omap_len, omap_max, omap_min, omap_new, omap_range_keys, omap_remove}
use std.ring.{ring_pop, ring_push_overwrite, ring_try_push, ring_with_capacity}
use std.slotmap.{SlotKey, SlotMap, slotmap_get, slotmap_insert, slotmap_len, slotmap_new, slotmap_remove}
use std.smallvec.{SmallVec8, smallvec_clear, smallvec_get, smallvec_is_spilled, smallvec_len, smallvec_new, smallvec_pop, smallvec_push, smallvec_set, smallvec_swap_remove}

pub fn main() {
    // 1. OrderedMap sorted order, overwrites, deletes, min/max, range.
    let mut om: OrderedMap<i32, i32> = omap_new()
    let seq = [50, 20, 70, 10, 30, 60, 80, 5, 15, 25, 35, 55, 65, 75, 85]
    for x in seq {
        assert omap_insert(mut om, x, x * 2) == None
    }
    assert omap_insert(mut om, 30, 999) == Some(60)
    assert omap_len(om) == 15usize
    assert omap_get(om, 30) == Some(999)
    assert omap_min(om) == Some((5, 10))
    assert omap_max(om) == Some((85, 170))
    assert omap_remove(mut om, 50) == Some(100)
    assert omap_remove(mut om, 5) == Some(10)
    assert omap_remove(mut om, 85) == Some(170)
    assert omap_remove(mut om, 999) == None
    let ks = omap_keys(om)
    assert ks.len() == 12usize
    let mut i = 1usize
    while i < ks.len() {
        assert ks[i - 1usize] < ks[i]
        i += 1usize
    }
    let rng = omap_range_keys(om, 20, 60)
    assert rng.len() == 6usize && rng[0usize] == 20 && rng[5usize] == 60

    // 2. SlotMap reuse and stale-key rejection.
    let mut sm: SlotMap<i32> = slotmap_new()
    let k1 = slotmap_insert(mut sm, 10)
    let k2 = slotmap_insert(mut sm, 20)
    assert slotmap_remove(mut sm, k1) == Some(10)
    assert slotmap_get(sm, k1) == None
    let k3 = slotmap_insert(mut sm, 30)
    assert k3.index == k1.index && k3.gen > k1.gen
    assert slotmap_get(sm, k1) == None
    assert slotmap_get(sm, k2) == Some(20)
    assert slotmap_get(sm, k3) == Some(30)
    assert slotmap_len(sm) == 2usize

    // 3. BitSet algebra + trailing zero clearing.
    let mut a = BitSet.new()
    let mut b = BitSet.new()
    assert a.set(0usize) && a.set(63usize) && a.set(64usize) && a.set(130usize)
    assert b.set(63usize) && b.set(130usize) && b.set(200usize)
    let u = a.union(b)
    let inter = a.intersection(b)
    assert u.len() == 5usize
    assert inter.len() == 2usize && inter.contains(63usize) && inter.contains(130usize)
    assert a.clear_bit(130usize) && !a.contains(130usize) && a.len() == 3usize
    assert a.next_set_bit(1usize) == Some(63usize)
    assert a.next_set_bit(65usize) == None

    // 4. Ring overwrite & zero-cap.
    let mut z = ring_with_capacity(0usize, 0)
    assert ring_try_push(mut z, 1).is_err() && ring_push_overwrite(mut z, 1) == Some(1)
    let mut r = ring_with_capacity(3usize, 0)
    assert ring_try_push(mut r, 1).is_ok() && ring_try_push(mut r, 2).is_ok() && ring_try_push(mut r, 3).is_ok() && ring_try_push(mut r, 4).is_err()
    assert ring_push_overwrite(mut r, 4) == Some(1)
    assert ring_pop(mut r) == Some(2) && ring_pop(mut r) == Some(3) && ring_pop(mut r) == Some(4) && ring_pop(mut r) == None

    // 5. SmallVec8 inline -> spill -> set -> pop -> clear.
    let mut sv: SmallVec8<i32> = smallvec_new(0)
    for j in 0..8 { smallvec_push(mut sv, j) }
    assert !smallvec_is_spilled(sv) && smallvec_len(sv) == 8usize
    assert smallvec_set(mut sv, 3usize, 33)
    assert smallvec_get(sv, 3usize) == Some(33)
    assert smallvec_swap_remove(mut sv, 0usize) == Some(0)
    smallvec_push(mut sv, 8)
    smallvec_push(mut sv, 9)
    assert smallvec_is_spilled(sv) && smallvec_len(sv) == 9usize
    assert smallvec_pop(mut sv) == Some(9)
    smallvec_clear(mut sv)
    assert smallvec_len(sv) == 0usize

    // 6. Interner determinism & lookup.
    let mut it = Interner.new()
    let s0 = it.intern("alpha")
    let s1 = it.intern("beta")
    let s2 = it.intern("alpha")
    assert s0 == s2 && s0 != s1
    assert it.resolve(s1) == Some("beta")
    assert it.get("missing") == None

    // 7. Graph multi-edges, self-loops, star center removal, O(1) remove_edge.
    let mut g = Graph.new()
    let center = g.add_node(0)
    let n1 = g.add_node(1)
    let n2 = g.add_node(2)
    let _ = g.add_edge(center, n1, 1)
    let Some(e_dup) = g.add_edge(center, n1, 2) else { assert false; return }
    let _ = g.add_edge(n1, center, 3)
    let _ = g.add_edge(center, center, 4)
    let _ = g.add_edge(n2, center, 5)
    assert g.edge_count() == 5usize
    assert g.remove_edge(e_dup).is_some()
    assert g.remove_edge(e_dup).is_none()
    assert g.edge_count() == 4usize
    assert g.in_degree(center) == 3usize
    let _ = g.remove_node(center)
    assert g.node_count() == 2usize && g.node_ids.len() == 2usize && g.edge_count() == 0usize
    assert g.out_degree(n1) == 0usize && g.in_degree(n1) == 0usize
    assert g.out_degree(n2) == 0usize && g.in_degree(n2) == 0usize
    println("ok")
}
"#;
    assert_eq!(run_slime_all_backends("collections_mc", src), "ok\n");
}

#[test]
fn path_time_term_cli_edge_cases_across_all_backends() {
    let src = r#"
use std.cli.{CliError, CliSpec, OptKind, Shell}
use std.path.{OsPath, PathFlavor}
use std.term.{AnsiColor, KeyEvent, TermStyle, parse_key_event, should_color, strip_ansi, style_text}
use std.time.{CivilDate, DateTime, MonotonicInstant, TzOffset, days_from_civil, fmt_rfc3339, is_leap_year, parse_rfc3339}

pub fn main() {
    // 1. Path: non-Unicode raw bytes preserved, strict to_str fails, lossy replaces, traversal blocked.
    let raw: [u8; 4] = [47u8, 0xffu8, 97u8, 0xfeu8]
    let p = OsPath.from_bytes(raw.as_slice())
    assert p.to_str().is_err()
    assert p.to_string_lossy().len() > 2usize
    let root = OsPath.from_str("/srv/root")
    assert root.join_checked("../escape".as_bytes(), PathFlavor.Posix).is_err()
    assert root.join_checked("/abs".as_bytes(), PathFlavor.Posix).is_err()
    assert root.join_checked("a\0b".as_bytes(), PathFlavor.Posix).is_err()
    let Ok(ok_p) = root.join_checked("sub/../ok.txt".as_bytes(), PathFlavor.Posix) else { assert false; return }
    assert ok_p.normalize(PathFlavor.Posix).to_str() == Ok(String.from("/srv/root/ok.txt"))
    let win = OsPath.from_str("C:\\dir\\..\\file.rs")
    assert win.normalize(PathFlavor.Windows).to_str() == Ok(String.from("C:\\file.rs"))

    // 2. Time: leap years, pre-epoch negative days, RFC3339 errors, monotonic overflow.
    assert !is_leap_year(1900i64) && is_leap_year(2000i64) && is_leap_year(2024i64)
    assert days_from_civil(CivilDate { year: 1969i64, month: 12u32, day: 31u32 }) == -1i64
    assert parse_rfc3339("1900-02-29T00:00:00Z").is_err()
    assert parse_rfc3339("2024-02-29T23:59:59+24:00").is_err()
    assert parse_rfc3339("2024-02-29T12:00:00+05:30").is_ok()
    let mut tbuf: [u8; 32] = [0u8; 32]
    let Ok(bad_dt) = parse_rfc3339("2024-02-29T12:00:00Z") else { assert false; return }
    let bad_off = DateTime { date: bad_dt.date, time: bad_dt.time, offset: TzOffset { minutes: 2000i32 } }
    assert fmt_rfc3339(bad_off, mut tbuf.as_mut_slice()).is_err()
    assert MonotonicInstant.from_ns(0xffffffffffffffffu64).checked_add_ns(1u64).is_err()

    // 3. Term: UTF-8 preservation in strip_ansi, NO_COLOR, incomplete CSI.
    assert !should_color(Some("1"), Some("xterm"), true)
    assert !should_color(None, Some("dumb"), true)
    assert !should_color(None, Some("xterm"), false)
    assert should_color(Some(""), Some("xterm"), true)
    let styled = style_text("café 😀", TermStyle.fg(AnsiColor.Rgb(10u8, 200u8, 50u8)), true)
    assert strip_ansi(styled.as_str()).as_str() == "café 😀"
    let inc: [u8; 2] = [27u8, 91u8]
    assert parse_key_event(inc.as_slice()) == (KeyEvent.Incomplete, 0usize)
    let del: [u8; 4] = [27u8, 91u8, 51u8, 126u8]
    assert parse_key_event(del.as_slice()) == (KeyEvent.Delete, 4usize)

    // 4. CliSpec: --no-flag, negative ints, --, required/missing/unknown/invalid errors, completions.
    let mut spec = CliSpec.new("app", "demo")
    spec.add_flag("color", "c", "color output")
    spec.add_option("delta", "d", "N", "signed offset", "", OptKind.Int, true)
    let Ok(p1) = spec.parse(["-c", "--no-color", "-d", "-42", "--", "-x"]) else { assert false; return }
    assert !p1.flag("color")
    assert p1.get_i64("delta") == Ok(Some(-42i64))
    assert p1.positionals.len() == 1usize && p1.positionals[0usize].as_str() == "-x"
    assert match spec.parse(["-c"]) { Err(CliError.MissingRequired(_)) => true, _ => false }
    assert match spec.parse(["--delta"]) { Err(CliError.MissingValue(_)) => true, _ => false }
    assert match spec.parse(["--delta=nope"]) { Err(CliError.InvalidValue(_)) => true, _ => false }
    assert match spec.parse(["--bogus"]) { Err(CliError.UnknownOption(_)) => true, _ => false }
    assert match spec.parse(["--help"]) { Err(CliError.HelpRequested) => true, _ => false }
    assert spec.render_completion(Shell.Bash).contains("--delta")
    assert spec.render_completion(Shell.Zsh).contains("'(-d --delta)'{{-d,--delta}}'[")
    assert spec.render_completion(Shell.Fish).contains("-l delta")
    println("ok")
}
"#;
    assert_eq!(run_slime_all_backends("tools_edges", src), "ok\n");
}

#[test]
fn l09_round2_review_regressions_across_all_backends() {
    // Valid gzip with FHCRC for "abc" computed via Python zlib.crc32.
    let py = Command::new("python3")
        .args([
            "-c",
            "import zlib; hdr=bytes([0x1f,0x8b,0x08,0x02,0,0,0,0,0,0xff]); hcrc=zlib.crc32(hdr)&0xffff; co=zlib.compressobj(wbits=-15); body=co.compress(b'abc')+co.flush(); crc=zlib.crc32(b'abc')&0xffffffff; print((hdr+hcrc.to_bytes(2,'little')+body+crc.to_bytes(4,'little')+(3).to_bytes(4,'little')).hex())",
        ])
        .output()
        .expect("python gzip fhcrc");
    assert!(py.status.success());
    let hex = String::from_utf8_lossy(&py.stdout);
    let hex = hex.trim();
    let gz_hcrc_hdr: Vec<u8> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex byte"))
        .collect();
    let mut gz_bad_hcrc = gz_hcrc_hdr.clone();
    gz_bad_hcrc[10] ^= 0xff;

    let src = format!(
        r#"
use std.cli.{{CliSpec, OptKind, Shell}}
use std.compress.{{deflate_decompress, gzip_decompress, zlib_decompress}}
use std.path.{{OsPath, PathFlavor}}
use std.term.{{KeyEvent, parse_key_event}}

pub fn main() {{
    // 1. Windows path root/drive-relative escapes, parent, and UNC normalize.
    let win_root = OsPath.from_str("C:\\app")
    assert win_root.join_checked("\\Windows\\System32".as_bytes(), PathFlavor.Windows).is_err()
    assert win_root.join_checked("/etc/passwd".as_bytes(), PathFlavor.Windows).is_err()
    assert win_root.join_checked("C:..\\secret".as_bytes(), PathFlavor.Windows).is_err()
    assert win_root.join_checked("C:secret".as_bytes(), PathFlavor.Windows).is_err()
    assert OsPath.from_str("C:\\file.txt").parent(PathFlavor.Windows).unwrap().to_str() == Ok(String.from("C:\\"))
    assert OsPath.from_str("C:\\").parent(PathFlavor.Windows).is_none()
    assert OsPath.from_str("\\\\server\\share\\a\\..\\b").normalize(PathFlavor.Windows).to_str() == Ok(String.from("\\\\server\\share\\b"))
    assert OsPath.from_str("\\\\server\\share\\a").parent(PathFlavor.Windows).unwrap().to_str() == Ok(String.from("\\\\server\\share\\"))
    assert OsPath.from_str("\\\\server\\share").parent(PathFlavor.Windows).is_none()

    // 2. Compress corrupt stream rejections (repeat overflow, FHCRC, trailing bytes).
    let dyn_over: [u8; 13] = [5u8, 192u8, 33u8, 9u8, 0u8, 0u8, 0u8, 0u8, 160u8, 255u8, 175u8, 237u8, 0u8]
    assert deflate_decompress(dyn_over.as_slice()).is_err()
    let z_trail: [u8; 15] = [120u8, 156u8, 75u8, 76u8, 74u8, 6u8, 0u8, 222u8, 173u8, 190u8, 239u8, 2u8, 77u8, 1u8, 39u8]
    assert zlib_decompress(z_trail.as_slice()).is_err()
    let gz_ok: [u8; {gol}] = {gob}
    let gz_bad: [u8; {gbl}] = {gbb}
    let Ok(gout) = gzip_decompress(gz_ok.as_slice()) else {{ assert false; return }}
    assert gout.len() == 3usize && gout[0usize] == 97u8 && gout[2usize] == 99u8
    assert gzip_decompress(gz_bad.as_slice()).is_err()

    // 3. Multi-byte CSI framing.
    let pgup: [u8; 4] = [27u8, 91u8, 53u8, 126u8]
    assert parse_key_event(pgup.as_slice()) == (KeyEvent.Unknown, 4usize)
    let ctrl_up: [u8; 6] = [27u8, 91u8, 49u8, 59u8, 53u8, 65u8]
    assert parse_key_event(ctrl_up.as_slice()) == (KeyEvent.Unknown, 6usize)
    let partial: [u8; 5] = [27u8, 91u8, 49u8, 59u8, 53u8]
    assert parse_key_event(partial.as_slice()) == (KeyEvent.Incomplete, 0usize)
    let del: [u8; 4] = [27u8, 91u8, 51u8, 126u8]
    assert parse_key_event(del.as_slice()) == (KeyEvent.Delete, 4usize)

    // 4. Non-Copy Vec<String> insert, chunks, windows.
    let mut vs: Vec<String> = Vec.new()
    vs.push(String.from("a"))
    vs.push(String.from("c"))
    vs.insert(1usize, String.from("b"))
    assert vs.len() == 3usize && vs[0usize].as_str() == "a" && vs[1usize].as_str() == "b" && vs[2usize].as_str() == "c"
    let cs = vs.chunks(2usize)
    assert cs.len() == 2usize && cs[0usize][1usize].as_str() == "b" && cs[1usize][0usize].as_str() == "c"
    let ws = vs.windows(2usize)
    assert ws.len() == 2usize && ws[1usize][0usize].as_str() == "b" && ws[1usize][1usize].as_str() == "c"

    // 5. Zsh short flag + bracket escaping in help text.
    let mut cli = CliSpec.new("tool", "demo")
    cli.add_flag("verbose", "v", "mode [fast]")
    let zsh = cli.render_completion(Shell.Zsh)
    assert zsh.contains("'(-v --verbose)'{{{{-v,--verbose}}}}'[mode \\[fast\\]]'")
    println("ok")
}}
"#,
        gol = gz_hcrc_hdr.len(),
        gob = fmt_u8_array(&gz_hcrc_hdr),
        gbl = gz_bad_hcrc.len(),
        gbb = fmt_u8_array(&gz_bad_hcrc),
    );
    assert_eq!(run_slime_all_backends("round2_regs", &src), "ok\n");
}
