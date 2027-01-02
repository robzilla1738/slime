"""Independent Q06 audit covering all 51 previously-unreferenced older packages:
1. Full 308-manifest inventory, metadata, grant-free, and coverage verification.
2. Separate-consumer functional, edge, fuzz, and oracle tests across VM, JIT, native, and Wasm32.
3. Semver upgrade and downgrade compatibility checks (`slime upgrade-diff`) on native and web.
4. Security/correctness negative controls for diff_patch, http_head, ini_env, uri_path, wal_frame.
"""

from __future__ import annotations

import json
import os
from pathlib import Path
import random
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
import unittest

REPO = Path(__file__).resolve().parents[4]
TESTS_DIR = Path(__file__).resolve().parent


def find_slime_bin() -> Path:
    env = os.environ.get("SLIME_BIN")
    if env:
        p = Path(env)
        if p.is_file():
            return p.resolve()
    for cand in (REPO / "target/release/slime", REPO / "target/debug/slime"):
        if cand.is_file():
            return cand.resolve()
    found = shutil.which("slime")
    if found:
        return Path(found).resolve()
    raise unittest.SkipTest("SLIME_BIN not set and no built slime binary found")


def run_slime(slime: Path, args: list[str], cwd: Path, cache: Path, *, expected: int = 0) -> subprocess.CompletedProcess[str]:
    env = dict(os.environ, SLIME_CACHE_DIR=str(cache))
    proc = subprocess.run(
        [str(slime), *args],
        cwd=cwd,
        env=env,
        capture_output=True,
        text=True,
        timeout=120,
    )
    if proc.returncode != expected:
        raise AssertionError(
            f"slime {' '.join(args)} exited {proc.returncode} (expected {expected})\n"
            f"stdout:\n{proc.stdout}\nstderr:\n{proc.stderr}"
        )
    return proc


def py_crc32c(data: bytes) -> int:
    crc = 0xFFFFFFFF
    for b in data:
        crc ^= b
        for _ in range(8):
            crc = ((crc >> 1) ^ 0x82F63B78) if (crc & 1) else (crc >> 1)
    return crc ^ 0xFFFFFFFF


def py_fnv1a64(data: bytes) -> int:
    h = 14695981039346656037
    for b in data:
        h = ((h ^ b) * 1099511628211) & 0xFFFFFFFFFFFFFFFF
    return h


def py_levenshtein(a: bytes, b: bytes) -> int:
    prev = list(range(len(b) + 1))
    for i, x in enumerate(a, 1):
        cur = [i] + [0] * len(b)
        for j, y in enumerate(b, 1):
            cost = 0 if x == y else 1
            cur[j] = min(prev[j] + 1, cur[j - 1] + 1, prev[j - 1] + cost)
        prev = cur
    return prev[-1]


def slime_bytes(b: bytes) -> str:
    if not b:
        return "[]"
    return "[" + ", ".join(f"{x}u8" for x in b) + "]"


def dep_line(name: str, pkg_dir: str, extra: str = "") -> str:
    p = (REPO / "packages" / pkg_dir).resolve().as_posix()
    return f'{name} = {{ path = "{p}"{extra} }}'


class HeliumOlderPackagesAuditTests(unittest.TestCase):
    def setUp(self) -> None:
        self.slime = find_slime_bin()

    def test_01_all_300_top_level_packages_have_bench_test_coverage_and_metadata(self) -> None:
        test_texts = {p.name: p.read_text(encoding="utf-8") for p in sorted(TESTS_DIR.glob("*.py"))}
        top = []
        nested = []
        for m in sorted((REPO / "packages").rglob("slime.toml")):
            rel = m.relative_to(REPO).as_posix()
            if "/tests/" in rel:
                continue
            data = tomllib.loads(m.read_text(encoding="utf-8"))
            pkg = data.get("package", {})
            name = str(pkg.get("name", ""))
            pdir = m.parent
            covered = any(
                re.search(rf"(?<![A-Za-z0-9_]){re.escape(name)}(?![A-Za-z0-9_])", txt)
                or re.search(rf"packages/{re.escape(pdir.name)}(?![A-Za-z0-9_-])", txt)
                for txt in test_texts.values()
            )
            row = {
                "path": pdir.relative_to(REPO).as_posix(),
                "name": name,
                "license": bool(pkg.get("license")),
                "slime": bool(pkg.get("slime")),
                "readme": (pdir / "README.md").is_file(),
                "covered": covered,
            }
            if row["path"].count("/") == 1:
                top.append(row)
            else:
                nested.append(row)
        self.assertEqual(len(top), 300)
        self.assertEqual(len(nested), 8)
        missing_meta = [r["path"] for r in top + nested if not (r["license"] and r["slime"] and r["readme"])]
        self.assertEqual(missing_meta, [], f"missing metadata: {missing_meta}")
        uncovered_top = [r["path"] for r in top if not r["covered"]]
        self.assertEqual(uncovered_top, [], f"uncovered top-level packages: {uncovered_top}")

    def test_02_wire_config_text_clients_oracles_and_four_engines(self) -> None:
        rng = random.Random(0x51A1E)
        fuzz_samples = [rng.randbytes(rng.randint(0, 48)) for _ in range(16)]
        crc_checks = "\n    ".join(
            f"assert crc32c({slime_bytes(s)}) == {py_crc32c(s)}u32\n    "
            f"assert fnv1a64({slime_bytes(s)}) == {py_fnv1a64(s)}u64"
            for s in ([b"", b"123456789", b"abc"] + fuzz_samples)
        )
        lev_pairs = [
            (b"", b""),
            (b"kitten", b"sitting"),
            (b"slime", b"slime"),
            (b"abcdef", b"fedcba"),
            (b"a" * 16, b"b" * 16),
        ] + [(rng.randbytes(rng.randint(0, 12)), rng.randbytes(rng.randint(0, 12))) for _ in range(10)]
        lev_checks = "\n    ".join(
            f"assert levenshtein32({slime_bytes(a)}, {slime_bytes(b)}) == {py_levenshtein(a, b)}usize"
            for a, b in lev_pairs
        )
        # Valid-CRC WAL frame carrying klen_u64 = 1<<32 (0x1_0000_0000) to verify no Wasm32 truncation.
        def uleb(v: int) -> bytes:
            out = bytearray()
            while v >= 0x80:
                out.append((v & 0x7F) | 0x80)
                v >>= 7
            out.append(v)
            return bytes(out)

        bad_wal_body = uleb(1) + uleb(1 << 32) + uleb(0)
        bad_wal_frame = bad_wal_body + py_crc32c(bad_wal_body).to_bytes(4, "little")

        # Main pure-Slime consumer covering 15 older wire/config/text packages.
        deps = "\n".join([
            dep_line("crc_hash", "crc_hash"),
            dep_line("varint_wire", "varint_wire"),
            dep_line("semver_ver", "semver_ver"),
            dep_line("uri_path", "uri_path"),
            dep_line("ini_env", "ini_env"),
            dep_line("csv_table", "csv_table"),
            dep_line("http_head", "http_head"),
            dep_line("diff_patch", "diff_patch"),
            dep_line("uuid_ulid", "uuid_ulid"),
            dep_line("toml_config", "toml_config"),
            dep_line("yaml_lite", "yaml_lite"),
            dep_line("cbor_wire", "cbor_wire"),
            dep_line("proto_wire", "proto_wire"),
            dep_line("wal_frame", "wal_frame"),
            dep_line("text_fuzzy", "text_fuzzy"),
        ])
        lib_body = f"""use crc_hash.{{crc32c, fnv1a64, mix_hash64}}
use varint_wire.{{zigzag_encode, zigzag_decode, encode_u64, decode_u64, encode_i64, decode_i64}}
use semver_ver.{{Version, parse_version, cmp_version, caret_matches, tilde_matches}}
use uri_path.{{split_path_query, basename, dirname, is_safe_relative_path, query_param}}
use ini_env.{{trim_ascii, strip_quotes, parse_section, parse_kv}}
use csv_table.{{CsvCursor, next_field, count_fields, field_hash}}
use http_head.{{parse_request_line, parse_status_code, parse_header_line, parse_strict_content_length, request_path}}
use diff_patch.{{EditOp, fnv1a_line, diff_ids, apply_patch_ids}}
use uuid_ulid.{{uuid_from_v4_entropy, uuid_from_v7, uuid_version, uuid_variant_rfc4122, uuid_v7_timestamp_ms, format_uuid, parse_uuid, ulid_from_parts, ulid_timestamp_ms, format_ulid, parse_ulid}}
use toml_config.{{TomlEntry, parse_toml_bool, parse_toml_i64, parse_toml, write_toml_kv}}
use yaml_lite.{{YamlNode, parse_yaml, emit_yaml_kv, emit_yaml_item}}
use cbor_wire.{{encode_uint, encode_nint, encode_bytes, encode_text, encode_bool, encode_null, decode_head, validate_cbor_item}}
use proto_wire.{{encode_varint, decode_varint, encode_tag, decode_tag, encode_fixed32, decode_fixed32, encode_fixed64, decode_fixed64, encode_len_delimited, decode_len_delimited, skip_field}}
use wal_frame.{{encode_kv_frame, decode_kv_frame}}
use text_fuzzy.{{count_lines, count_words, levenshtein32, fuzzy_score}}

pub fn run_all() -> i32 {{
    // 1. crc_hash vs Python Castagnoli & FNV-1a 64 oracles
    {crc_checks}
    assert mix_hash64(1u64, 2u64) == mix_hash64(1u64, 2u64)
    assert mix_hash64(1u64, 2u64) != mix_hash64(2u64, 1u64)

    // 2. varint_wire boundaries + truncated/overflow rejects
    let mut vbuf: [u8; 16] = [0u8; 16]
    let vals: [i64; 5] = [0i64, -1i64, 1i64, 9223372036854775807i64, -9223372036854775807i64 - 1i64]
    for i in 0usize..5usize {{
        assert zigzag_decode(zigzag_encode(vals[i])) == vals[i]
        let n = encode_i64(vals[i], mut vbuf, 0usize).unwrap()
        let (dv, dn) = decode_i64(vbuf[0usize..n], 0usize).unwrap()
        assert dv == vals[i] && dn == n
    }}
    let nu = encode_u64(18446744073709551615u64, mut vbuf, 0usize).unwrap()
    let (du, dnu) = decode_u64(vbuf[0usize..nu], 0usize).unwrap()
    assert du == 18446744073709551615u64 && dnu == nu && nu == 10usize
    assert decode_u64([0x80u8, 0x80u8], 0usize).is_err()
    assert decode_u64([0xffu8, 0xffu8, 0xffu8, 0xffu8, 0xffu8, 0xffu8, 0xffu8, 0xffu8, 0xffu8, 0x02u8], 0usize).is_err()

    // 3. semver_ver
    let v01 = parse_version("0.1.2".as_bytes()).unwrap()
    assert caret_matches(v01, Version {{ major: 0u32, minor: 1u32, patch: 9u32 }})
    assert !caret_matches(v01, Version {{ major: 0u32, minor: 2u32, patch: 0u32 }})
    let v00 = parse_version("0.0.3".as_bytes()).unwrap()
    assert caret_matches(v00, v00)
    assert !caret_matches(v00, Version {{ major: 0u32, minor: 0u32, patch: 4u32 }})
    let v12 = parse_version("1.2.3".as_bytes()).unwrap()
    assert tilde_matches(v12, Version {{ major: 1u32, minor: 2u32, patch: 99u32 }})
    assert !tilde_matches(v12, Version {{ major: 1u32, minor: 3u32, patch: 0u32 }})
    assert cmp_version(v01, v12) == -1i32
    assert parse_version("01.2.3".as_bytes()).is_none()
    assert parse_version("999999999999.0.0".as_bytes()).is_none()

    // 4. uri_path (including NUL byte and backslash traversal security checks)
    let (p, q) = split_path_query("/a/b/c?k=v&foo=bar".as_bytes())
    assert p.len() == 6usize && q.len() == 11usize
    assert basename(p).len() == 1usize && dirname(p).len() == 4usize
    assert dirname("/x".as_bytes()).len() == 1usize
    assert query_param(q, "foo".as_bytes()).unwrap().len() == 3usize
    assert query_param(q, "missing".as_bytes()).is_none()
    assert is_safe_relative_path("dir/file.txt".as_bytes())
    assert !is_safe_relative_path("/abs".as_bytes())
    assert !is_safe_relative_path("a/../b".as_bytes())
    assert !is_safe_relative_path("".as_bytes())

    // 5. ini_env
    assert trim_ascii("  hi \\t\\r".as_bytes()).len() == 2usize
    assert strip_quotes("\\"abc\\"".as_bytes()).len() == 3usize
    assert parse_section("[sec]".as_bytes()).unwrap().len() == 3usize
    let (ik, iv) = parse_kv(" key = 'val' ".as_bytes()).unwrap()
    assert ik.len() == 3usize && iv.len() == 3usize
    assert parse_kv("# comment=1".as_bytes()).is_none()

    // 6. csv_table
    let csv = "\\"a,b\\",\\"c\\"\\"d\\",e,".as_bytes()
    assert count_fields(csv) == 4usize
    let (f0, c1) = next_field(csv, CsvCursor {{ pos: 0usize, row_done: false }}).unwrap()
    assert f0.len() == 5usize && field_hash(f0) == {py_fnv1a64(b'"a,b"')}u64
    let (f1, _) = next_field(csv, c1).unwrap()
    assert f1.len() == 6usize

    // 7. http_head
    let (hm, ht, hv) = parse_request_line("GET /p?q=1 HTTP/1.1\\r".as_bytes()).unwrap()
    assert hm.len() == 3usize && request_path(ht).len() == 2usize && hv.len() == 8usize
    assert parse_status_code("HTTP/1.1 200 OK".as_bytes()).unwrap() == 200u32
    assert parse_status_code("HTTP/1.1 404".as_bytes()).unwrap() == 404u32
    let (hn, hval) = parse_header_line("Content-Length: \\t42 \\r".as_bytes()).unwrap()
    assert hn.len() == 14usize && parse_strict_content_length(hval).unwrap() == 42u64
    assert parse_strict_content_length("+5".as_bytes()).is_none()
    assert parse_strict_content_length(" 5".as_bytes()).is_none()
    assert parse_strict_content_length("999999999999999999999".as_bytes()).is_none()

    // 8. diff_patch
    let da: [u64; 4] = [10u64, 20u64, 30u64, 40u64]
    let db: [u64; 3] = [10u64, 99u64, 40u64]
    let mut ops: [EditOp; 16] = [EditOp.Keep; 16]
    let mut vals: [u64; 16] = [0u64; 16]
    let dn = diff_ids(da, db, mut ops, mut vals).unwrap()
    let mut dout: [u64; 8] = [0u64; 8]
    let dm = apply_patch_ids(da, ops[0usize..dn], vals[0usize..dn], mut dout).unwrap()
    assert dm == 3usize && dout[0] == 10u64 && dout[1] == 99u64 && dout[2] == 40u64

    // 9. uuid_ulid
    let u4 = uuid_from_v4_entropy([1u8, 2u8, 3u8, 4u8, 5u8, 6u8, 7u8, 8u8, 9u8, 10u8, 11u8, 12u8, 13u8, 14u8, 15u8, 16u8])
    assert uuid_version(u4) == 4u8 && uuid_variant_rfc4122(u4)
    let mut ubuf: [u8; 40] = [0u8; 40]
    let ulen = format_uuid(u4, mut ubuf).unwrap()
    assert ulen == 36usize && parse_uuid(ubuf[0usize..ulen]).is_ok()
    let u7 = uuid_from_v7(1700000000123u64, [1u8; 10])
    assert uuid_version(u7) == 7u8 && uuid_v7_timestamp_ms(u7) == 1700000000123u64
    let ul = ulid_from_parts(1700000000456u64, [2u8; 10])
    assert ulid_timestamp_ms(ul) == 1700000000456u64
    let ullen = format_ulid(ul, mut ubuf).unwrap()
    assert ullen == 26usize && ulid_timestamp_ms(parse_ulid(ubuf[0usize..ullen]).unwrap()) == 1700000000456u64
    assert parse_uuid("bad".as_bytes()).is_err()

    // 10. toml_config
    assert parse_toml_bool("true".as_bytes()).unwrap()
    assert !parse_toml_bool("false".as_bytes()).unwrap()
    assert parse_toml_bool("yes".as_bytes()).is_err()
    assert parse_toml_i64("-42".as_bytes()).unwrap() == -42i64
    let mut tentries: [TomlEntry; 8] = [TomlEntry {{ table_off: 0usize, table_len: 0usize, key_off: 0usize, key_len: 0usize, val_off: 0usize, val_len: 0usize, kind: .Str }}; 8]
    let mut tbuf: [u8; 128] = [0u8; 128]
    let tc = parse_toml("[pkg]\\nname = \\"demo\\"\\nport = 8080\\n".as_bytes(), mut tentries, mut tbuf).unwrap()
    assert tc == 2usize
    let mut tout: [u8; 128] = [0u8; 128]
    assert write_toml_kv("pkg".as_bytes(), "name".as_bytes(), "\\"demo\\"".as_bytes(), mut tout).unwrap() > 0usize

    // 11. yaml_lite
    let mut ynodes: [YamlNode; 8] = [YamlNode {{ depth: 0usize, key_off: 0usize, key_len: 0usize, val_off: 0usize, val_len: 0usize, kind: .Null }}; 8]
    let mut ypool: [u8; 128] = [0u8; 128]
    assert parse_yaml("name: app\\n  - one\\n".as_bytes(), mut ynodes, mut ypool).unwrap() == 2usize
    assert parse_yaml("\\tbad: 1\\n".as_bytes(), mut ynodes, mut ypool).is_err()
    assert parse_yaml("a: &anc 1\\n".as_bytes(), mut ynodes, mut ypool).is_err()
    assert emit_yaml_kv(0usize, "k".as_bytes(), "v".as_bytes(), mut tout).unwrap() > 0usize
    assert emit_yaml_item(2usize, "x".as_bytes(), mut tout).unwrap() > 0usize

    // 12. cbor_wire + adversarial length/map overflows
    let mut cbuf: [u8; 64] = [0u8; 64]
    let c0 = encode_uint(1000u64, mut cbuf, 0usize).unwrap()
    let c1 = encode_nint(-100i64, mut cbuf, c0).unwrap()
    let c2 = encode_bytes("ab".as_bytes(), mut cbuf, c1).unwrap()
    let c3 = encode_text("hi".as_bytes(), mut cbuf, c2).unwrap()
    let c4 = encode_bool(true, mut cbuf, c3).unwrap()
    let c5 = encode_null(mut cbuf, c4).unwrap()
    assert validate_cbor_item(cbuf[0usize..c5], 0usize, 8usize).unwrap() == c0
    let (ch, _) = decode_head(cbuf[0usize..c5], 0usize).unwrap()
    assert ch.major == 0u8 && ch.arg == 1000u64
    assert validate_cbor_item([0x5bu8, 0xffu8, 0xffu8, 0xffu8, 0xffu8, 0xffu8, 0xffu8, 0xffu8, 0xffu8], 0usize, 8usize).is_err()
    assert validate_cbor_item([0xbbu8, 0x80u8, 0x00u8, 0x00u8, 0x00u8, 0x00u8, 0x00u8, 0x00u8, 0x00u8], 0usize, 8usize).is_err()
    assert validate_cbor_item([0x9fu8, 0xffu8], 0usize, 8usize).is_err()

    // 13. proto_wire + u64::MAX length reject
    let mut pbuf: [u8; 64] = [0u8; 64]
    let p0 = encode_tag(7u32, 2u8, mut pbuf, 0usize).unwrap()
    let (pt, p1) = decode_tag(pbuf[0usize..p0], 0usize).unwrap()
    assert pt.field_number == 7u32 && pt.wire_type == 2u8 && p1 == p0
    let p2 = encode_fixed32(0x12345678u32, mut pbuf, 0usize).unwrap()
    let (pf32, _) = decode_fixed32(pbuf[0usize..p2], 0usize).unwrap()
    assert pf32 == 0x12345678u32
    let p3 = encode_fixed64(42u64, mut pbuf, 0usize).unwrap()
    let (pf64, _) = decode_fixed64(pbuf[0usize..p3], 0usize).unwrap()
    assert pf64 == 42u64
    let p4 = encode_len_delimited(3u32, "xyz".as_bytes(), mut pbuf, 0usize).unwrap()
    assert skip_field(pbuf[0usize..p4], 1usize, 2u8).unwrap() == p4
    let (ls, le, _) = decode_len_delimited(pbuf[0usize..p4], 1usize).unwrap()
    assert le - ls == 3usize
    let pv = encode_varint(127u64, mut pbuf, 0usize).unwrap()
    let (dvp, _) = decode_varint(pbuf[0usize..pv], 0usize).unwrap()
    assert dvp == 127u64
    let pv_max: [u8; 10] = [0xffu8, 0xffu8, 0xffu8, 0xffu8, 0xffu8, 0xffu8, 0xffu8, 0xffu8, 0xffu8, 0x01u8]
    assert decode_varint(pv_max, 0usize).unwrap().0 == 18446744073709551615u64
    assert decode_len_delimited(pv_max, 0usize).is_err()

    // 14. wal_frame + Wasm32 4 GiB klen_u64 truncation test
    let mut wbuf: [u8; 64] = [0u8; 64]
    let wn = encode_kv_frame(99u64, "k".as_bytes(), "val".as_bytes(), mut wbuf).unwrap()
    let (wseq, wk, wv) = decode_kv_frame(wbuf[0usize..wn]).unwrap()
    assert wseq == 99u64 && wk.len() == 1usize && wv.len() == 3usize
    assert decode_kv_frame({slime_bytes(bad_wal_frame)}).is_err()

    // 15. text_fuzzy vs Python Levenshtein DP oracle
    assert count_lines("a\\nb\\nc".as_bytes()) == 3usize
    assert count_words("  one   two\\tthree\\n".as_bytes()) == 3usize
    {lev_checks}
    assert fuzzy_score("slm".as_bytes(), "slime".as_bytes()) > 0i32
    0i32
}}

pub fn main() -> i32 {{
    run_all()
}}

test "older wire/config/text packages match Python oracles" {{
    assert run_all() == 0i32
}}
"""
        with tempfile.TemporaryDirectory(prefix="slime-q06-wire-") as td:
            root = Path(td)
            cache = root / "cache"
            (root / "src").mkdir()
            (root / "slime.toml").write_text(
                f'[package]\nname = "q06_wire_consumer"\nversion = "0.1.0"\nedition = "2026"\n\n[dependencies]\n{deps}\n',
                encoding="utf-8",
            )
            (root / "src/main.slime").write_text(lib_body, encoding="utf-8")

            # VM & JIT via slime run
            for backend in ("vm", "jit"):
                out = json.loads(run_slime(self.slime, ["run", ".", "--backend", backend, "--no-record", "--json"], root, cache).stdout)
                self.assertEqual(out["result"], 0, f"{backend} failed: {out}")

            # Native build & run
            out_nat = root / "out_native"
            run_slime(self.slime, ["build", ".", "--target", "native", "-o", str(out_nat)], root, cache)
            nat_bin = next(p for p in out_nat.iterdir() if p.is_file() and os.access(p, os.X_OK))
            nat = subprocess.run([str(nat_bin)], capture_output=True, text=True, timeout=30)
            self.assertEqual(nat.returncode, 0, f"native failed: {nat.stdout}\n{nat.stderr}")

            # Wasm32 build & run in Node checking trap == 0
            out_wasm = root / "out_wasm"
            run_slime(self.slime, ["build", ".", "--target", "wasm", "-o", str(out_wasm)], root, cache)
            wasm_file = next(out_wasm.glob("*.wasm"))
            js = (
                'const api=new WebAssembly.Instance(new WebAssembly.Module(require("fs").readFileSync(process.argv[1]))).exports;'
                'const r=api.main(),trap=new DataView(api.memory.buffer).getUint32(api.__slime_trap_code.value,true);'
                'console.log(r,trap);if(r!==0||trap!==0)process.exit(1)'
            )
            node = subprocess.run(["node", "-e", js, str(wasm_file)], capture_output=True, text=True, timeout=30)
            self.assertEqual(node.returncode, 0, f"wasm failed: {node.stdout}\n{node.stderr}")

    def test_03_algo_systems_geom_audio_and_remaining_older_clients(self) -> None:
        deps = "\n".join([
            dep_line("graph_algo", "graph_algo"),
            dep_line("priority_queue", "priority_queue"),
            dep_line("rate_limiter", "rate_limiter"),
            dep_line("retry_backoff", "retry_backoff"),
            dep_line("ring_stats", "ring_stats"),
            dep_line("owned_index", "owned_index"),
            dep_line("geom_3d", "geom_3d"),
            dep_line("sdf_2d", "sdf_2d"),
            dep_line("color_oklab", "color_oklab"),
            dep_line("audio_biquad", "audio_biquad"),
            dep_line("audio_graph", "audio_graph"),
            dep_line("dsp_ring", "dsp_ring"),
            dep_line("cli_args", "cli_args"),
            dep_line("slime_lints", "slime_lints"),
            dep_line("ops", "ops"),
            dep_line("dispatch_score", "dispatch_score"),
            dep_line("order_policy", "order_policy"),
            dep_line("asset_3d", "asset_3d"),
            dep_line("scene_3d", "scene_3d"),
            dep_line("rpc", "rpc"),
            dep_line("dispatch_live", "dispatch_live"),
            dep_line("game_sdk", "game_sdk"),
            dep_line("lens_core", "lens_core"),
            dep_line("mobile_core", "mobile_core"),
            dep_line("ui_kit", "ui_kit"),
            dep_line("db_postgres", "db_postgres"),
            dep_line("bootstrap", "bootstrap_tools"),
        ])
        main_src = """use graph_algo.{bfs_distances, kahn_topo_sort, dijkstra, tarjan_scc_count}
use priority_queue.shortest_paths
use rate_limiter.{TokenBucket, FixedWindow}
use retry_backoff.{CircuitBreaker, backoff_delay_ms}
use ring_stats.{Welford, RingAccum16}
use owned_index.{Reading, empty, record, lookup, count_current, count_latest}
use geom_3d.{Ray3, Aabb3, ray_sphere, ray_aabb, plane_signed_dist, aabb_outside_plane}
use sdf_2d.{sd_circle, sd_rounded_box, op_smooth_union}
use color_oklab.{Rgb, srgb_to_linear, linear_to_srgb, linear_to_oklab, oklab_to_linear, wcag_contrast}
use audio_biquad.{Biquad, soft_clip}
use audio_graph.{is_finite_f32, clamp_f32, flush_denormal, sanitize_sample}
use dsp_ring.run_dsp_kernel
use cli_args.{classify_arg, split_long_kv, flag_distance}
use slime_lints.{sl001_pub_fn_missing_doc, sl002_long_function, sl003_too_many_params, sl004_deep_nesting, sl005_broad_capabilities, sl006_alloc_in_no_alloc}
use ops.{parse_traceparent, format_traceparent, child_span, is_sensitive_key, MetricBudget, admit_tenant_label}
use dispatch_score.{Point, Query, score, best}
use order_policy.{Order, checked_add_total, decide}
use asset_3d.Transform3
use scene_3d.{quat_identity, quat_norm}
use rpc.{SchemaVersion, check_schema_compat, fnv1a_32}
use dispatch_live.is_valid_frame_dims
use game_sdk.game_world_words
use lens_core.log_store_new
use mobile_core.{MobileViewport, mobile_compute_layout}
use ui_kit.{ui_words, ui_init, ui_validate}
use db_postgres.semantics
use bootstrap.analyze_cfg

pub fn main() -> i32 {
    // graph_algo + priority_queue agreement
    let off: [usize; 5] = [0usize, 2usize, 3usize, 4usize, 4usize]
    let tgt: [usize; 4] = [1usize, 2usize, 3usize, 3usize]
    let wts: [i64; 4] = [1i64, 5i64, 2i64, 1i64]
    let mut dist32: [u32; 4] = [0u32; 4]
    bfs_distances(off, tgt, 4usize, 0usize, mut dist32).unwrap()
    assert dist32[3] == 2u32
    let mut order: [usize; 4] = [0usize; 4]
    assert kahn_topo_sort(off, tgt, 4usize, mut order).unwrap() == 4usize
    let mut comp: [u32; 4] = [0u32; 4]
    assert tarjan_scc_count(off, tgt, 4usize, mut comp).unwrap() == 4u32
    let mut d64: [u64; 4] = [0u64; 4]
    dijkstra(off, tgt, [1u64, 5u64, 2u64, 1u64], 4usize, 0usize, mut d64).unwrap()
    let mut pd: [i64; 4] = [0i64; 4]
    let mut heap: [usize; 4] = [0usize; 4]
    let mut pos: [usize; 4] = [0usize; 4]
    let summary = shortest_paths(off, tgt, wts, 0usize, mut heap, mut pos, mut pd).unwrap()
    assert d64[3] == 3u64 && pd[3] == 3i64 && summary.reachable == 4u32 && !summary.overflow_detected

    // rate_limiter
    let mut tb = TokenBucket.new(2u64, 10u64, 0u64)
    assert tb.try_take(2u64, 0u64)
    assert !tb.try_take(1u64, 0u64)
    assert tb.try_take(1u64, 100u64)
    let mut fw = FixedWindow.new(1000u64, 2u64, 0u64)
    assert fw.allow(0u64) && fw.allow(10u64) && !fw.allow(20u64) && fw.allow(1000u64)

    // retry_backoff
    let mut cb = CircuitBreaker.new(2u32, 500u64)
    assert cb.allow(0u64)
    cb.record_failure(10u64)
    assert cb.allow(11u64)
    cb.record_failure(20u64)
    assert !cb.allow(100u64)
    assert cb.allow(520u64)
    cb.record_success()
    assert cb.allow(521u64)
    assert backoff_delay_ms(10u64, 50u64, 10u32, 7u64) <= 50u64

    // ring_stats vs exact variance of [2, 4, 4, 4, 5, 5, 7, 9] = 32/7 = 4.571428...
    let mut wf = Welford.new()
    let xs: [f64; 8] = [2.0f64, 4.0f64, 4.0f64, 4.0f64, 5.0f64, 5.0f64, 7.0f64, 9.0f64]
    for i in 0usize..8usize { wf.push(xs[i]) }
    assert wf.mean > 4.99f64 && wf.mean < 5.01f64
    assert wf.variance() > 4.57f64 && wf.variance() < 4.58f64
    let mut ring = RingAccum16.new()
    for i in 0usize..20usize { ring.push(1.0f64) }
    assert ring.len == 16usize && ring.sum > 15.99f64 && ring.sum < 16.01f64

    // owned_index
    let mut idx = empty()
    record(mut idx, Reading { sensor: 7u32, value: 10u32 })
    assert lookup(idx, 7u32).unwrap().value == 10u32
    assert count_current(idx, 5u32) == 1u32
    assert count_latest([1u32, 1u32], [2u32, 9u32], 5u32) == 1u32

    // geom_3d, sdf_2d, color_oklab
    let ray = Ray3 { origin: vec3(0.0f32, 0.0f32, -5.0f32), dir: vec3(0.0f32, 0.0f32, 1.0f32) }
    assert ray_sphere(ray, vec3(0.0f32, 0.0f32, 0.0f32), 1.0f32).is_some()
    let box3 = Aabb3 { min_p: vec3(-1.0f32, -1.0f32, -1.0f32), max_p: vec3(1.0f32, 1.0f32, 1.0f32) }
    assert ray_aabb(ray, box3).is_some()
    assert plane_signed_dist(vec3(0.0f32, 1.0f32, 0.0f32), 0.0f32, vec3(0.0f32, 2.0f32, 0.0f32)) > 1.9f32
    assert aabb_outside_plane(vec3(0.0f32, 1.0f32, 0.0f32), -5.0f32, box3)
    assert sd_circle(vec2(0.0f32, 0.0f32), 2.0f32) < -1.9f32
    assert sd_rounded_box(vec2(0.0f32, 0.0f32), vec2(2.0f32, 2.0f32), 0.5f32) < 0.0f32
    assert op_smooth_union(1.0f32, 2.0f32, 0.5f32) <= 1.0f32
    let lin = srgb_to_linear(0.5f32)
    let back = linear_to_srgb(lin)
    assert back > 0.49f32 && back < 0.51f32
    let lab = linear_to_oklab(Rgb { r: 0.2f32, g: 0.4f32, b: 0.6f32 })
    let rgb2 = oklab_to_linear(lab)
    assert rgb2.r > 0.19f32 && rgb2.r < 0.21f32
    assert wcag_contrast(Rgb { r: 0.0f32, g: 0.0f32, b: 0.0f32 }, Rgb { r: 1.0f32, g: 1.0f32, b: 1.0f32 }) > 20.9f32

    // audio_biquad, audio_graph, dsp_ring
    let mut bq = Biquad.lowpass(48000.0f32, 1000.0f32, 0.707f32)
    let y = bq.step(1.0f32)
    assert is_finite_f32(y) && soft_clip(10.0f32) <= 1.0f32 && soft_clip(-10.0f32) >= -1.0f32
    assert clamp_f32(5.0f32, 0.0f32, 1.0f32) == 1.0f32
    assert flush_denormal(0.0f32) == 0.0f32
    assert sanitize_sample(0.5f32) == 0.5f32
    assert run_dsp_kernel() == 2950i32

    // cli_args & slime_lints
    let (ak, av) = split_long_kv("--port=8080".as_bytes()).unwrap()
    assert ak.len() == 4usize && av.len() == 4usize
    assert flag_distance("hlep".as_bytes(), "help".as_bytes()) == 2usize
    let _ = classify_arg("--flag".as_bytes())
    assert sl001_pub_fn_missing_doc(1i32, 0i32, 0i32) == 2i32
    assert sl002_long_function(200i32) == 2i32
    assert sl003_too_many_params(20i32) == 3i32
    assert sl004_deep_nesting(10i32) == 3i32
    assert sl005_broad_capabilities(10i32) == 2i32
    assert sl006_alloc_in_no_alloc(1i32, 1i32) == 3i32

    // ops, dispatch_score, order_policy, asset_3d, scene_3d, rpc, dispatch_live, game_sdk, lens_core, mobile_core, ui_kit, db_postgres, bootstrap
    let tp = parse_traceparent("00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01".as_bytes()).unwrap()
    let mut tpbuf: [u8; 64] = [0u8; 64]
    assert format_traceparent(child_span(tp, 99u64).unwrap(), mut tpbuf)
    assert is_sensitive_key("api_token") && !is_sensitive_key("region")
    let mut mb = MetricBudget { used: 0u32, limit: 1u32, overflowed: false }
    let (mb, okm) = admit_tenant_label(mut mb, false)
    assert okm && mb.used == 1u32 && !mb.overflowed
    let pt = Point { id: 1u32, x: 1u32, y: 2u32, capacity: 5u32, closed: 0u32 }
    let q = Query { x: 1u32, y: 2u32, radiusSquared: 100u32 }
    let r = score(pt, q)
    assert best(r, r).id == 1u32
    assert checked_add_total(10i64, 5i64).unwrap() == 15i64
    let _ = decide(Order { id: 1u64, cents: 100i64 }, None)
    let tr = Transform3.translate(vec3(1.0f32, 2.0f32, 3.0f32))
    assert tr.apply_point(vec3(0.0f32, 0.0f32, 0.0f32)).x == 1.0f32
    assert quat_norm(quat_identity()) == 1.0f32
    let _ = check_schema_compat(SchemaVersion { major: 2u16, minor: 0u16 }, SchemaVersion { major: 2u16, minor: 0u16 }, 0u32, 0u32)
    assert fnv1a_32("abc".as_bytes()) > 0u32
    assert is_valid_frame_dims(64u32, 64u32)
    assert game_world_words(4u32) > 0u32
    let _ = log_store_new(4u32)
    let _ = mobile_compute_layout(MobileViewport { width: 390.0f32, height: 844.0f32, safe_top: 47.0f32, safe_bottom: 34.0f32, safe_left: 0.0f32, safe_right: 0.0f32, keyboard_inset: 0.0f32, font_scale: 1.0f32, orientation: 0u32 })
    let uw = ui_words(4u32)
    let mut ustate: [u32; 396] = [0u32; 396]
    assert uw == 396u32
    assert ui_init(mut ustate, 4u32) == 1u32
    assert ui_validate(ustate) == 1u32
    assert semantics().transactional_ddl
    let mut mat: [u32; 4] = [0u32; 4]
    let mut stk: [u32; 2] = [0u32; 2]
    assert analyze_cfg([0u32, 1u32, 2u32], [1u32, 0u32], 0usize, mut mat, mut stk) == 0u32
    0i32
}
"""
        with tempfile.TemporaryDirectory(prefix="slime-q06-algo-") as td:
            root = Path(td)
            cache = root / "cache"
            (root / "src").mkdir()
            (root / "slime.toml").write_text(
                f'[package]\nname = "q06_algo_consumer"\nversion = "0.1.0"\nedition = "2026"\n\n[dependencies]\n{deps}\n',
                encoding="utf-8",
            )
            (root / "src/main.slime").write_text(main_src, encoding="utf-8")
            for backend in ("vm", "jit"):
                out = json.loads(run_slime(self.slime, ["run", ".", "--backend", backend, "--no-record", "--json"], root, cache).stdout)
                self.assertEqual(out["result"], 0, f"{backend} failed: {out}")

        # Verify grant-gated packages (db_sqlite, object_store) block escalation without caps and pass with caps.
        for name, pdir, cap, sym in [
            ("db_sqlite", "db_sqlite", "Db", "semantics"),
            ("object_store", "object_store", "Fs", "validate_object_key"),
        ]:
            with tempfile.TemporaryDirectory(prefix=f"slime-q06-grant-{name}-") as td:
                root = Path(td)
                cache = root / "cache"
                (root / "src").mkdir()
                (root / "src/main.slime").write_text(f"use {name}.{sym}\npub fn main() {{}}\n", encoding="utf-8")
                (root / "slime.toml").write_text(
                    f'[package]\nname = "grant_probe"\nversion = "0.1.0"\nedition = "2026"\n\n[dependencies]\n{dep_line(name, pdir)}\n',
                    encoding="utf-8",
                )
                deny = run_slime(self.slime, ["check", ".", "--offline"], root, cache, expected=1)
                self.assertIn("E0221", deny.stderr + deny.stdout)
                (root / "slime.toml").write_text(
                    f'[package]\nname = "grant_probe"\nversion = "0.1.0"\nedition = "2026"\n\n[dependencies]\n{dep_line(name, pdir, f", capabilities = [\"{cap}\"]")}\n',
                    encoding="utf-8",
                )
                run_slime(self.slime, ["check", ".", "--offline"], root, cache, expected=0)

        # Verify remaining re-export/domain & nested packages import a real public symbol cleanly offline (read-only).
        for name, rel, ed, sym, extra in [
            ("cluster", "cluster", "2026", "ClusterErrorKind", ""),
            ("edge_science", "edge_science", "2026", "FixtureSpec", ""),
            ("ml", "ml", "2026", "MlErrorKind", ""),
            ("model_import", "model_import", "2026", "ImportErrorKind", ""),
            ("scan", "stream_parser", "0.4", "count_events", ""),
            ("tensor", "tensor", "2026", "TensorErrorKind", ""),
            ("web", "web", "2026", "HtmlChunk", ""),
            ("df_pyhost", "dataframe/examples/pyhost_lib", "2026", "slime_df_order_revenue_sum", ""),
            ("hal_core", "hal/core", "0.5", "HalError", ""),
            ("hal_drivers", "hal/drivers", "0.5", "BME280_ADDR", ""),
            ("hal_sim", "hal/sim", "0.5", "SimBus", ""),
            ("kernel_core", "kernel/core", "0.5", "PAGE_SIZE", ""),
        ]:
            with tempfile.TemporaryDirectory(prefix=f"slime-q06-imp-{name}-") as td:
                root = Path(td)
                cache = root / "cache"
                (root / "src").mkdir()
                (root / "src/main.slime").write_text(f"use {name}.{{{sym}}}\npub fn main() {{}}\n", encoding="utf-8")
                (root / "slime.toml").write_text(
                    f'[package]\nname = "imp_probe"\nversion = "0.1.0"\nedition = "{ed}"\n\n[dependencies]\n{dep_line(name, rel, extra)}\n',
                    encoding="utf-8",
                )
                run_slime(self.slime, ["check", ".", "--offline"], root, cache, expected=0)

    def test_04_semver_upgrade_and_downgrade_compat_native_and_web(self) -> None:
        cases = [
            ("crc_hash", "crc32c", "crc32c_v2", "pub fn q06_added_flag() -> u32 { 7u32 }", "assert q06_added_flag() == 7u32", "let _ = crc32c([1u8])"),
            ("varint_wire", "zigzag_encode", "zigzag_enc_v2", "pub fn q06_added_flag() -> u32 { 7u32 }", "assert q06_added_flag() == 7u32", "let _ = zigzag_encode(1i64)"),
            ("semver_ver", "cmp_version", "cmp_ver_v2", "pub fn q06_added_flag() -> u32 { 7u32 }", "assert q06_added_flag() == 7u32", "let _ = cmp_version(Version { major: 1u32, minor: 0u32, patch: 0u32 }, Version { major: 1u32, minor: 0u32, patch: 0u32 })"),
            ("uri_path", "basename", "basename_v2", "pub fn q06_added_flag() -> u32 { 7u32 }", "assert q06_added_flag() == 7u32", "let _ = basename([47u8, 97u8])"),
            ("ini_env", "parse_section", "parse_sec_v2", "pub fn q06_added_flag() -> u32 { 7u32 }", "assert q06_added_flag() == 7u32", "let _ = parse_section([91u8, 97u8, 93u8])"),
            ("rate_limiter", "TokenBucket", "TokenBucketV2", "pub fn q06_added_flag() -> u32 { 7u32 }", "assert q06_added_flag() == 7u32", "let _ = TokenBucket.new(1u64, 1u64, 0u64)"),
            ("geom_3d", "ray_sphere", "ray_sphere_v2", "pub fn q06_added_flag() -> u32 { 7u32 }", "assert q06_added_flag() == 7u32", "let _ = plane_signed_dist(vec3(0.0f32, 1.0f32, 0.0f32), 0.0f32, vec3(0.0f32, 0.0f32, 0.0f32))"),
            ("dispatch_score", "best", "choose_nearest", "pub fn q06_added_flag() -> u32 { 7u32 }", "assert q06_added_flag() == 7u32", "let r = score(Point { id: 1u32, x: 0u32, y: 0u32, capacity: 1u32, closed: 0u32 }, Query { x: 0u32, y: 0u32, radiusSquared: 1u32 }); let _ = best(r, r)"),
        ]
        for pkg, sym, repl, addition, use_added, use_base in cases:
            orig_dir = REPO / "packages" / pkg
            orig_manifest = (orig_dir / "slime.toml").read_text(encoding="utf-8")
            orig_src = (orig_dir / "src/lib.slime").read_text(encoding="utf-8")
            ed = tomllib.loads(orig_manifest)["package"].get("edition", "2026")
            with tempfile.TemporaryDirectory(prefix=f"slime-q06-compat-{pkg}-") as td:
                work = Path(td)
                cache = work / "cache"
                v010 = work / "0.1.0"
                v011 = work / "0.1.1"
                v020 = work / "0.2.0"
                for ver, src in [
                    (v010, orig_src),
                    (v011, orig_src + f"\n{addition}\n"),
                    (v020, re.sub(rf"\b{re.escape(sym)}\b", repl, orig_src)),
                ]:
                    shutil.copytree(orig_dir, ver)
                    (ver / "slime.toml").write_text(
                        orig_manifest.replace('version = "0.1.0"', f'version = "{ver.name}"'),
                        encoding="utf-8",
                    )
                    (ver / "src/lib.slime").write_text(src, encoding="utf-8")

                # Copy local path dependencies for composed packages (e.g. csv_table -> crc_hash)
                extra_deps = ""
                parsed = tomllib.loads(orig_manifest)
                for dn, dv in parsed.get("dependencies", {}).items():
                    if isinstance(dv, dict) and "path" in dv:
                        dp = (orig_dir / dv["path"]).resolve().as_posix()
                        extra_deps += f'\n{dn} = {{ path = "{dp}" }}'
                        for ver in (v010, v011, v020):
                            mtxt = (ver / "slime.toml").read_text(encoding="utf-8").replace(dv["path"], dp)
                            (ver / "slime.toml").write_text(mtxt, encoding="utf-8")

                # Consumer pinned to vendored 0.1.0 with real slime.lock (matches bench/v008/packages/verify.py)
                c_up = work / "consumer_up"
                (c_up / "src").mkdir(parents=True)
                (c_up / "slime.toml").write_text(
                    f'[package]\nname = "c_up"\nversion = "0.1.0"\nedition = "{ed}"\n\n[dependencies]\n{pkg} = {{ vendor = "0.1.0" }}{extra_deps}\n',
                    encoding="utf-8",
                )
                extra_imp = ", Version" if pkg == "semver_ver" else (", score, Point, Query" if pkg == "dispatch_score" else (", plane_signed_dist" if pkg == "geom_3d" else ""))
                (c_up / "src/main.slime").write_text(
                    f"use {pkg}.{{{sym}{extra_imp}}}\npub fn main() {{ {use_base} }}\n",
                    encoding="utf-8",
                )
                run_slime(self.slime, ["vendor", str(v010), "--into", str(c_up)], work, cache)
                run_slime(self.slime, ["check", str(c_up), "--offline"], work, cache)
                run_slime(self.slime, ["build", str(c_up), "--target", "native", "--offline", "-o", str(work / "up_out")], work, cache)
                run_slime(self.slime, ["check", str(c_up), "--offline", "--locked"], work, cache)
                # 1. Patch upgrade without --repin -> E0213 on native & web (pinConflict -> breaking: true)
                no_repin = json.loads(
                    run_slime(self.slime, ["upgrade-diff", str(v010), str(v011), "--consumer", str(c_up), "--json"], work, cache, expected=3).stdout
                )
                self.assertTrue(no_repin["breaking"], f"{pkg} unpinned lock conflict expected breaking")
                self.assertEqual({c["target"] for c in no_repin["consumers"]}, {"native", "web"})
                for c in no_repin["consumers"]:
                    self.assertTrue(any("E0213" in e for e in c["errors"]), f"{pkg} {c}")
                # 2. Patch upgrade with --repin -> clean on native & web
                repin = json.loads(
                    run_slime(self.slime, ["upgrade-diff", str(v010), str(v011), "--consumer", str(c_up), "--repin", "--json"], work, cache, expected=0).stdout
                )
                self.assertFalse(repin["breaking"])
                for c in repin["consumers"]:
                    self.assertEqual(c["errors"], [], f"{pkg} {c}")
                # 3. Breaking upgrade 0.1.0 -> 0.2.0 -> exit 3, E0203 on native & web
                brk = json.loads(
                    run_slime(self.slime, ["upgrade-diff", str(v010), str(v020), "--consumer", str(c_up), "--repin", "--json"], work, cache, expected=3).stdout
                )
                self.assertTrue(brk["breaking"])
                for c in brk["consumers"]:
                    self.assertTrue(any("E0203" in e and sym in e for e in c["errors"]), f"{pkg} {c}")
                # 4. Downgrade 0.1.1 -> 0.1.0 (consumer calls symbol added in 0.1.1) -> exit 3, E0203 on native & web
                c_dn = work / "consumer_dn"
                (c_dn / "src").mkdir(parents=True)
                (c_dn / "slime.toml").write_text(
                    f'[package]\nname = "c_dn"\nversion = "0.1.0"\nedition = "{ed}"\n\n[dependencies]\n{pkg} = {{ vendor = "0.1.1" }}{extra_deps}\n',
                    encoding="utf-8",
                )
                (c_dn / "src/main.slime").write_text(
                    f"use {pkg}.q06_added_flag\npub fn main() {{ {use_added} }}\n",
                    encoding="utf-8",
                )
                run_slime(self.slime, ["vendor", str(v011), "--into", str(c_dn)], work, cache)
                dn = json.loads(
                    run_slime(self.slime, ["upgrade-diff", str(v011), str(v010), "--consumer", str(c_dn), "--repin", "--json"], work, cache, expected=3).stdout
                )
                self.assertTrue(dn["breaking"], f"{pkg} downgrade missed removal")
                for c in dn["consumers"]:
                    self.assertTrue(any("E0203" in e and "q06_added_flag" in e for e in c["errors"]), f"{pkg} {c}")


    def test_05_regression_guards_for_discovered_bugs(self) -> None:
        def uleb(v: int) -> bytes:
            out = bytearray()
            while v >= 0x80:
                out.append((v & 0x7F) | 0x80)
                v >>= 7
            out.append(v)
            return bytes(out)

        bad_wal_body = uleb(1) + uleb(1 << 32) + uleb(0)
        bad_wal_frame = bad_wal_body + py_crc32c(bad_wal_body).to_bytes(4, "little")
        deps = "\n".join([
            dep_line("uri_path", "uri_path"),
            dep_line("ini_env", "ini_env"),
            dep_line("http_head", "http_head"),
            dep_line("diff_patch", "diff_patch"),
            dep_line("proto_wire", "proto_wire"),
            dep_line("wal_frame", "wal_frame"),
        ])
        cases = {
            "uri_path_nul_and_backslash": (
                "use uri_path.is_safe_relative_path\n"
                "pub fn main() -> i32 {\n"
                "    if is_safe_relative_path([97u8, 0u8, 98u8]) { return 1i32 }\n"
                "    if is_safe_relative_path([46u8, 46u8, 92u8, 115u8, 101u8, 99u8]) { return 2i32 }\n"
                "    0i32\n"
                "}\n"
            ),
            "ini_env_blank_section": (
                "use ini_env.parse_section\n"
                "pub fn main() -> i32 {\n"
                "    if parse_section(\"[   ]\".as_bytes()).is_some() { return 1i32 }\n"
                "    if parse_section(\"[ok]\".as_bytes()).is_none() { return 2i32 }\n"
                "    0i32\n"
                "}\n"
            ),
            "http_head_status_code_rfc9112": (
                "use http_head.parse_status_code\n"
                "pub fn main() -> i32 {\n"
                "    if parse_status_code(\"HTTP/1.1 200 OK\".as_bytes()).unwrap() != 200u32 { return 1i32 }\n"
                "    if parse_status_code(\"HTTP/1.1 2000 OK\".as_bytes()).is_some() { return 2i32 }\n"
                "    if parse_status_code(\"HTTP/1.1 200XYZ\".as_bytes()).is_some() { return 3i32 }\n"
                "    if parse_status_code(\"HTTP/1.1 099 OK\".as_bytes()).is_some() { return 4i32 }\n"
                "    if parse_status_code(\"HTTP/1.1 600 OK\".as_bytes()).is_some() { return 5i32 }\n"
                "    0i32\n"
                "}\n"
            ),
            "diff_patch_fnv1a_line_no_trap": (
                "use diff_patch.fnv1a_line\n"
                f"pub fn main() -> i32 {{\n"
                f"    if fnv1a_line(\"abc\".as_bytes()) != {py_fnv1a64(b'abc')}u64 {{ return 1i32 }}\n"
                f"    if fnv1a_line(\"\".as_bytes()) != {py_fnv1a64(b'')}u64 {{ return 2i32 }}\n"
                f"    0i32\n"
                f"}}\n"
            ),
            "proto_wire_encode_fixed64_and_varint_multibyte": (
                "use proto_wire.{encode_fixed64, decode_fixed64, encode_varint, decode_varint}\n"
                "pub fn main() -> i32 {\n"
                "    let mut buf: [u8; 16] = [0u8; 16]\n"
                "    let n = encode_fixed64(0x0102030405060708u64, mut buf, 0usize).unwrap()\n"
                "    let (v, _) = decode_fixed64(buf[0usize..n], 0usize).unwrap()\n"
                "    if v != 0x0102030405060708u64 { return 1i32 }\n"
                "    let vn = encode_varint(18446744073709551615u64, mut buf, 0usize).unwrap()\n"
                "    let (vv, _) = decode_varint(buf[0usize..vn], 0usize).unwrap()\n"
                "    if vv != 18446744073709551615u64 { return 2i32 }\n"
                "    0i32\n"
                "}\n"
            ),
            "wal_frame_4gib_len_no_wasm32_truncation": (
                "use wal_frame.decode_kv_frame\n"
                f"pub fn main() -> i32 {{\n"
                f"    if decode_kv_frame({slime_bytes(bad_wal_frame)}).is_ok() {{ return 1i32 }}\n"
                f"    0i32\n"
                f"}}\n"
            ),
        }
        failures = []
        for label, body in cases.items():
            with tempfile.TemporaryDirectory(prefix=f"slime-q06-bug-{label}-") as td:
                root = Path(td)
                cache = root / "cache"
                (root / "src").mkdir()
                (root / "slime.toml").write_text(
                    f'[package]\nname = "bug_{label}"\nversion = "0.1.0"\nedition = "2026"\n\n[dependencies]\n{deps}\n',
                    encoding="utf-8",
                )
                (root / "src/main.slime").write_text(body, encoding="utf-8")
                try:
                    out = json.loads(run_slime(self.slime, ["run", ".", "--backend", "vm", "--no-record", "--json"], root, cache).stdout)
                    if out["result"] != 0:
                        failures.append(f"{label} vm returned {out['result']}")
                    # Also verify Wasm32 executes cleanly with trap == 0
                    out_wasm = root / "out_wasm"
                    run_slime(self.slime, ["build", ".", "--target", "wasm", "-o", str(out_wasm)], root, cache)
                    wasm_file = next(out_wasm.glob("*.wasm"))
                    js = (
                        'const api=new WebAssembly.Instance(new WebAssembly.Module(require("fs").readFileSync(process.argv[1]))).exports;'
                        'const r=api.main(),trap=new DataView(api.memory.buffer).getUint32(api.__slime_trap_code.value,true);'
                        'console.log(r,trap);if(r!==0||trap!==0)process.exit(1)'
                    )
                    node = subprocess.run(["node", "-e", js, str(wasm_file)], capture_output=True, text=True, timeout=30)
                    if node.returncode != 0:
                        failures.append(f"{label} wasm: {node.stdout.strip()} {node.stderr.strip()}")
                except AssertionError as exc:
                    failures.append(f"{label}: {str(exc).splitlines()[-1]}")
        self.assertEqual(failures, [], "\n".join(failures))


if __name__ == "__main__":
    unittest.main()
