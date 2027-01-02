"""Independent adversarial review tests for Helium Q06 older-package fixes (bbd80de8 vs ff3f0ad0).

Written solely from `git diff ff3f0ad0...bbd80de8 -- packages/` and the six package source files
before reading `test_helium_older_packages_audit.py` or `helium-coverage-audit.md`:
  - uri_path: NUL, backslash, traversal, boundaries, Windows drive / encoded notes
  - ini_env: empty/whitespace/tab/CRLF section headers, unclosed `[`, kv/quote boundaries
  - http_head: RFC 9112 §4 status-code boundaries (099/100/599/600), trailing SP/TAB/CRLF/non-ASCII
  - diff_patch: 64-bit FNV-1a parity vs Python oracle (empty, binary, UTF-8, 4 KiB) + LCS/patch edges
  - proto_wire: varint/fixed64 roundtrips (0/127/128/255/256/u64::MAX), overflow, Wasm32 len checks
  - wal_frame: valid-CRC32C crafted u64::MAX / u32::MAX+1 / wrap-sum lengths on VM, JIT, native & Wasm32
"""

from __future__ import annotations

import os
from pathlib import Path
import struct
import subprocess
import tempfile
import unittest

PKG_BENCH = Path(__file__).resolve().parents[1]
REPO_ROOT = PKG_BENCH.parents[2]


def _slime_bin() -> Path:
    env = os.environ.get("SLIME_BIN")
    if env:
        return Path(env).resolve(strict=True)
    for cand in (REPO_ROOT / "target/release/slime", REPO_ROOT / "target/debug/slime"):
        if cand.is_file():
            return cand
    raise unittest.SkipTest("SLIME_BIN not set and no built slime binary found")


def _fnv1a_64(data: bytes) -> int:
    h = 0xCBF29CE484222325
    for b in data:
        h = ((h ^ b) * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return h


def _crc32c(data: bytes) -> int:
    crc = 0xFFFFFFFF
    for b in data:
        crc ^= b
        for _ in range(8):
            if crc & 1:
                crc = (crc >> 1) ^ 0x82F63B78
            else:
                crc >>= 1
    return (crc ^ 0xFFFFFFFF) & 0xFFFFFFFF


def _varint(v: int) -> bytes:
    out = bytearray()
    while v >= 0x80:
        out.append((v & 0x7F) | 0x80)
        v >>= 7
    out.append(v)
    return bytes(out)


def _byte_arr(data: bytes) -> str:
    if not data:
        return "[]"
    return "[" + ", ".join(f"{b}u8" for b in data) + "]"


def _build_wal_frame(seq: int, klen: int, vlen: int, payload: bytes, bad_crc: bool = False) -> bytes:
    body = _varint(seq) + _varint(klen) + _varint(vlen) + payload
    crc = _crc32c(body)
    if bad_crc:
        crc ^= 1
    return body + struct.pack("<I", crc)


def _generate_slime_consumer() -> str:
    fnv_cases = [
        ("empty", b""),
        ("single_a", b"a"),
        ("hello", b"hello"),
        ("nul", b"\x00"),
        ("ff", b"\xff"),
        ("mixed", b"\x00\xff\x80\x7f\x01\xfe"),
        ("utf8", "héllo 🌍".encode("utf-8")),
    ]
    fnv_checks = []
    for label, raw in fnv_cases:
        want = _fnv1a_64(raw)
        fnv_checks.append(
            f'    let fnv_{label}: [u8; {len(raw)}] = {_byte_arr(raw)}\n'
            f'    assert fnv1a_line(fnv_{label}) == {want}u64'
        )
    # 4096-byte deterministic pattern for wrapping_mul stress
    long_raw = bytes((i * 131 + 17) & 0xFF for i in range(4096))
    long_want = _fnv1a_64(long_raw)

    # Crafted valid-CRC32C WAL frames
    u64_max = (1 << 64) - 1
    u32_plus1 = 1 << 32
    wal_cases = [
        ("klen_u64_max", _build_wal_frame(1, u64_max, 0, b"")),
        ("vlen_u64_max", _build_wal_frame(1, 0, u64_max, b"")),
        ("klen_u32_p1", _build_wal_frame(1, u32_plus1, 0, b"")),
        ("vlen_u32_p1", _build_wal_frame(1, 0, u32_plus1, b"")),
        ("sum_wrap_u64", _build_wal_frame(1, 2, u64_max - 1, b"ab")),
        ("short_payload", _build_wal_frame(1, 2, 2, b"abc")),
        ("extra_byte", _build_wal_frame(1, 1, 1, b"abc")),
    ]
    wal_checks = []
    for label, raw in wal_cases:
        wal_checks.append(
            f'    let wal_{label}: [u8; {len(raw)}] = {_byte_arr(raw)}\n'
            f'    match decode_kv_frame(wal_{label}) {{\n'
            f'        Err(.Truncated) => {{}},\n'
            f'        _ => {{ return 50i32 }},\n'
            f'    }}'
        )
    wal_bad_crc = _build_wal_frame(1, 1, 1, b"xy", bad_crc=True)
    wal_overlong_body = _varint(1) + bytes([0xFF] * 9 + [0x02]) + _varint(0)
    wal_overlong = wal_overlong_body + struct.pack("<I", _crc32c(wal_overlong_body))

    lines = f"""use uri_path.{{is_safe_relative_path, split_path_query, query_param}}
use ini_env.{{parse_section, parse_kv, strip_quotes}}
use http_head.{{parse_status_code, parse_strict_content_length}}
use diff_patch.{{fnv1a_line, diff_ids, apply_patch_ids, EditOp}}
use proto_wire.{{encode_varint, decode_varint, encode_fixed64, decode_fixed64, encode_fixed32, decode_fixed32, encode_tag, decode_tag, decode_len_delimited, zigzag_encode_i64, zigzag_decode_i64, WIRE_VARINT}}
use wal_frame.{{encode_kv_frame, decode_kv_frame}}

pub fn run_all() -> i32 {{
    // 1. uri_path
    let u_ok1: [u8; 1] = [97u8]
    let u_ok2: [u8; 5] = [97u8, 47u8, 46u8, 47u8, 98u8] // "a/./b"
    let u_ok3: [u8; 2] = [97u8, 47u8] // "a/"
    let u_ok4: [u8; 8] = [102u8, 111u8, 111u8, 46u8, 46u8, 98u8, 97u8, 114u8] // "foo..bar"
    let u_ok5: [u8; 3] = [46u8, 46u8, 46u8] // "..."
    let u_ok6: [u8; 3] = [46u8, 46u8, 97u8] // "..a"
    let u_ok7: [u8; 3] = [97u8, 46u8, 46u8] // "a.."
    if !is_safe_relative_path(u_ok1) || !is_safe_relative_path(u_ok2) || !is_safe_relative_path(u_ok3) ||
       !is_safe_relative_path(u_ok4) || !is_safe_relative_path(u_ok5) || !is_safe_relative_path(u_ok6) ||
       !is_safe_relative_path(u_ok7) {{
        return 10i32
    }}
    let u_empty: [u8] = []
    let u_abs: [u8; 2] = [47u8, 97u8]
    let u_nul1: [u8; 3] = [97u8, 0u8, 98u8]
    let u_nul2: [u8; 1] = [0u8]
    let u_nul3: [u8; 2] = [97u8, 0u8]
    let u_bs1: [u8; 3] = [97u8, 92u8, 98u8]
    let u_bs2: [u8; 1] = [92u8]
    let u_bs3: [u8; 6] = [46u8, 46u8, 92u8, 101u8, 116u8, 99u8] // "..\\etc"
    let u_dd1: [u8; 2] = [46u8, 46u8]
    let u_dd2: [u8; 4] = [46u8, 46u8, 47u8, 97u8]
    let u_dd3: [u8; 4] = [97u8, 47u8, 46u8, 46u8]
    let u_dd4: [u8; 6] = [97u8, 47u8, 46u8, 46u8, 47u8, 98u8]
    if is_safe_relative_path(u_empty) || is_safe_relative_path(u_abs) ||
       is_safe_relative_path(u_nul1) || is_safe_relative_path(u_nul2) || is_safe_relative_path(u_nul3) ||
       is_safe_relative_path(u_bs1) || is_safe_relative_path(u_bs2) || is_safe_relative_path(u_bs3) ||
       is_safe_relative_path(u_dd1) || is_safe_relative_path(u_dd2) || is_safe_relative_path(u_dd3) ||
       is_safe_relative_path(u_dd4) {{
        return 11i32
    }}
    let tgt: [u8; 10] = [47u8, 112u8, 63u8, 107u8, 61u8, 49u8, 63u8, 50u8, 38u8, 120u8]
    let (tp, tq) = split_path_query(tgt)
    if tp.len() != 2usize || tq.len() != 7usize {{ return 12i32 }}
    let qk: [u8; 1] = [107u8]
    match query_param(tq, qk) {{
        Some(v) => if v.len() != 3usize {{ return 13i32 }},
        None => return 13i32,
    }}

    // 2. ini_env
    let s_empty: [u8] = []
    let s_ws: [u8; 3] = [32u8, 9u8, 13u8]
    let s_br: [u8; 2] = [91u8, 93u8] // "[]"
    let s_sp: [u8; 3] = [91u8, 32u8, 93u8] // "[ ]"
    let s_sp3: [u8; 5] = [91u8, 32u8, 32u8, 32u8, 93u8] // "[   ]"
    let s_tab: [u8; 4] = [91u8, 9u8, 13u8, 93u8] // "[\\t\\r]"
    let s_unclosed: [u8; 2] = [91u8, 97u8]
    let s_unopened: [u8; 2] = [97u8, 93u8]
    let s_trail: [u8; 5] = [91u8, 97u8, 93u8, 32u8, 120u8]
    if parse_section(s_empty).is_some() || parse_section(s_ws).is_some() ||
       parse_section(s_br).is_some() || parse_section(s_sp).is_some() ||
       parse_section(s_sp3).is_some() || parse_section(s_tab).is_some() ||
       parse_section(s_unclosed).is_some() || parse_section(s_unopened).is_some() ||
       parse_section(s_trail).is_some() {{
        return 20i32
    }}
    let s_ok: [u8; 9] = [32u8, 9u8, 91u8, 32u8, 97u8, 98u8, 9u8, 93u8, 13u8]
    match parse_section(s_ok) {{
        Some(n) => if n.len() != 2usize || n[0] != 97u8 || n[1] != 98u8 {{ return 21i32 }},
        None => return 21i32,
    }}
    let q_one: [u8; 1] = [34u8]
    if strip_quotes(q_one).len() != 1usize {{ return 22i32 }}
    let q_mis: [u8; 3] = [34u8, 97u8, 39u8]
    if strip_quotes(q_mis).len() != 3usize {{ return 23i32 }}
    let kv_empty_val: [u8; 4] = [107u8, 61u8, 34u8, 34u8]
    match parse_kv(kv_empty_val) {{
        Some((k, v)) => if k.len() != 1usize || v.len() != 0usize {{ return 24i32 }},
        None => return 24i32,
    }}

    // 3. http_head
    let h_100: [u8; 21] = [72u8,84u8,84u8,80u8,47u8,49u8,46u8,49u8,32u8,49u8,48u8,48u8,32u8,67u8,111u8,110u8,116u8,105u8,110u8,117u8,101u8]
    let h_204: [u8; 12] = [72u8,84u8,84u8,80u8,47u8,49u8,46u8,49u8,32u8,50u8,48u8,52u8]
    let h_204_cr: [u8; 13] = [72u8,84u8,84u8,80u8,47u8,49u8,46u8,49u8,32u8,50u8,48u8,52u8,13u8]
    let h_204_sp: [u8; 13] = [72u8,84u8,84u8,80u8,47u8,49u8,46u8,49u8,32u8,50u8,48u8,52u8,32u8]
    let h_599: [u8; 14] = [72u8,84u8,84u8,80u8,47u8,49u8,46u8,49u8,32u8,53u8,57u8,57u8,32u8,88u8]
    match parse_status_code(h_100) {{ Some(c) => if c != 100u32 {{ return 30i32 }}, None => return 30i32 }}
    match parse_status_code(h_204) {{ Some(c) => if c != 204u32 {{ return 30i32 }}, None => return 30i32 }}
    match parse_status_code(h_204_cr) {{ Some(c) => if c != 204u32 {{ return 30i32 }}, None => return 30i32 }}
    match parse_status_code(h_204_sp) {{ Some(c) => if c != 204u32 {{ return 30i32 }}, None => return 30i32 }}
    match parse_status_code(h_599) {{ Some(c) => if c != 599u32 {{ return 30i32 }}, None => return 30i32 }}
    let h_099: [u8; 15] = [72u8,84u8,84u8,80u8,47u8,49u8,46u8,49u8,32u8,48u8,57u8,57u8,32u8,79u8,75u8]
    let h_000: [u8; 15] = [72u8,84u8,84u8,80u8,47u8,49u8,46u8,49u8,32u8,48u8,48u8,48u8,32u8,79u8,75u8]
    let h_600: [u8; 15] = [72u8,84u8,84u8,80u8,47u8,49u8,46u8,49u8,32u8,54u8,48u8,48u8,32u8,79u8,75u8]
    let h_2000: [u8; 16] = [72u8,84u8,84u8,80u8,47u8,49u8,46u8,49u8,32u8,50u8,48u8,48u8,48u8,32u8,79u8,75u8]
    let h_200x: [u8; 15] = [72u8,84u8,84u8,80u8,47u8,49u8,46u8,49u8,32u8,50u8,48u8,48u8,88u8,89u8,90u8]
    let h_200t: [u8; 15] = [72u8,84u8,84u8,80u8,47u8,49u8,46u8,49u8,32u8,50u8,48u8,48u8,9u8,79u8,75u8]
    let h_200n: [u8; 14] = [72u8,84u8,84u8,80u8,47u8,49u8,46u8,49u8,32u8,50u8,48u8,48u8,13u8,10u8]
    let h_200z: [u8; 13] = [72u8,84u8,84u8,80u8,47u8,49u8,46u8,49u8,32u8,50u8,48u8,48u8,0u8]
    let h_200hi: [u8; 13] = [72u8,84u8,84u8,80u8,47u8,49u8,46u8,49u8,32u8,50u8,48u8,48u8,128u8]
    let h_2sp: [u8; 16] = [72u8,84u8,84u8,80u8,47u8,49u8,46u8,49u8,32u8,32u8,50u8,48u8,48u8,32u8,79u8,75u8]
    let h_plus: [u8; 12] = [72u8,84u8,84u8,80u8,47u8,49u8,46u8,49u8,32u8,43u8,50u8,48u8]
    if parse_status_code(h_099).is_some() || parse_status_code(h_000).is_some() ||
       parse_status_code(h_600).is_some() || parse_status_code(h_2000).is_some() ||
       parse_status_code(h_200x).is_some() || parse_status_code(h_200t).is_some() ||
       parse_status_code(h_200n).is_some() || parse_status_code(h_200z).is_some() ||
       parse_status_code(h_200hi).is_some() || parse_status_code(h_2sp).is_some() ||
       parse_status_code(h_plus).is_some() {{
        return 31i32
    }}
    let cl_max: [u8; 20] = {_byte_arr(b"18446744073709551615")}
    let cl_ovf: [u8; 20] = {_byte_arr(b"18446744073709551616")}
    match parse_strict_content_length(cl_max) {{
        Some(v) => if v != 18446744073709551615u64 {{ return 32i32 }},
        None => return 32i32,
    }}
    if parse_strict_content_length(cl_ovf).is_some() {{ return 33i32 }}

    // 4. diff_patch FNV-1a + 32-line LCS
{chr(10).join(fnv_checks)}
    let mut big_line: [u8; 4096] = [0u8; 4096]
    for i in 0usize..4096usize {{
        big_line[i] = ((i * 131usize + 17usize) & 255usize).to_u8()
    }}
    if fnv1a_line(big_line) != {long_want}u64 {{ return 40i32 }}
    let mut da: [u64; 32] = [0u64; 32]
    let mut db: [u64; 32] = [0u64; 32]
    for i in 0usize..32usize {{
        da[i] = i.to_u64()
        db[i] = (31usize - i).to_u64()
    }}
    let mut ops: [EditOp; 64] = [EditOp.Keep; 64]
    let mut vals: [u64; 64] = [0u64; 64]
    let dn = match diff_ids(da, db, mut ops, mut vals) {{ Ok(n) => n, Err(_) => return 41i32 }}
    let mut dout: [u64; 64] = [0u64; 64]
    let dm = match apply_patch_ids(da, ops[0usize..dn], vals[0usize..dn], mut dout) {{ Ok(m) => m, Err(_) => return 42i32 }}
    if dm != 32usize {{ return 43i32 }}
    for i in 0usize..32usize {{ if dout[i] != db[i] {{ return 44i32 }} }}
    let d33: [u64; 33] = [0u64; 33]
    if diff_ids(d33, db, mut ops, mut vals).is_ok() {{ return 45i32 }}

    // 5. proto_wire
    let vals_u64: [u64; 12] = [
        0u64, 1u64, 127u64, 128u64, 255u64, 256u64,
        16383u64, 16384u64, 4294967295u64, 4294967296u64,
        9223372036854775807u64, 18446744073709551615u64,
    ]
    let mut pbuf: [u8; 16] = [0u8; 16]
    for i in 0usize..12usize {{
        let x = vals_u64[i]
        let n = match encode_varint(x, mut pbuf, 0usize) {{ Ok(k) => k, Err(_) => return 60i32 }}
        let (got, end_p) = match decode_varint(pbuf[0usize..n], 0usize) {{ Ok(r) => r, Err(_) => return 61i32 }}
        if got != x || end_p != n {{ return 62i32 }}
        if x == 18446744073709551615u64 {{
            if n != 10usize || pbuf[9] != 1u8 {{ return 63i32 }}
            for b in 0usize..9usize {{ if pbuf[b] != 255u8 {{ return 63i32 }} }}
        }}
        let fn_n = match encode_fixed64(x, mut pbuf, 0usize) {{ Ok(k) => k, Err(_) => return 64i32 }}
        let (fg, f_end) = match decode_fixed64(pbuf[0usize..fn_n], 0usize) {{ Ok(r) => r, Err(_) => return 65i32 }}
        if fg != x || f_end != 8usize {{ return 66i32 }}
    }}
    let mut small9: [u8; 9] = [0u8; 9]
    if encode_varint(18446744073709551615u64, mut small9, 0usize).is_ok() {{ return 67i32 }}
    let ovf_hi: [u8; 10] = [255u8,255u8,255u8,255u8,255u8,255u8,255u8,255u8,255u8,128u8]
    if decode_varint(ovf_hi, 0usize).is_ok() {{ return 68i32 }}
    let len_u64_max: [u8; 10] = [255u8,255u8,255u8,255u8,255u8,255u8,255u8,255u8,255u8,1u8]
    let len_u32_p1: [u8; 5] = [128u8,128u8,128u8,128u8,16u8]
    if decode_len_delimited(len_u64_max, 0usize).is_ok() {{ return 69i32 }}
    if decode_len_delimited(len_u32_p1, 0usize).is_ok() {{ return 70i32 }}
    let f32_n = match encode_fixed32(305419896u32, mut pbuf, 0usize) {{ Ok(k) => k, Err(_) => return 71i32 }}
    let (f32_g, _) = match decode_fixed32(pbuf[0usize..f32_n], 0usize) {{ Ok(r) => r, Err(_) => return 72i32 }}
    if f32_g != 305419896u32 {{ return 73i32 }}
    let tn = match encode_tag(536870911u32, WIRE_VARINT, mut pbuf, 0usize) {{ Ok(k) => k, Err(_) => return 74i32 }}
    let (tg, _) = match decode_tag(pbuf[0usize..tn], 0usize) {{ Ok(r) => r, Err(_) => return 75i32 }}
    if tg.field_number != 536870911u32 || tg.wire_type != WIRE_VARINT {{ return 76i32 }}
    if encode_tag(536870912u32, WIRE_VARINT, mut pbuf, 0usize).is_ok() {{ return 77i32 }}
    if zigzag_decode_i64(zigzag_encode_i64(-1i64)) != -1i64 {{ return 78i32 }}
    if zigzag_decode_i64(zigzag_encode_i64(42i64)) != 42i64 {{ return 79i32 }}

    // 6. wal_frame
    let mut wbuf: [u8; 64] = [0u8; 64]
    let wk: [u8; 0] = []
    let wv: [u8; 0] = []
    let wn = match encode_kv_frame(0u64, wk, wv, mut wbuf) {{ Ok(n) => n, Err(_) => return 80i32 }}
    match decode_kv_frame(wbuf[0usize..wn]) {{
        Ok((s, k, v)) => if s != 0u64 || k.len() != 0usize || v.len() != 0usize {{ return 81i32 }},
        Err(_) => return 81i32,
    }}
{chr(10).join(wal_checks)}
    let wal_bad: [u8; {len(wal_bad_crc)}] = {_byte_arr(wal_bad_crc)}
    match decode_kv_frame(wal_bad) {{
        Err(.BadCrc) => {{}},
        _ => return 82i32,
    }}
    let wal_ovl: [u8; {len(wal_overlong)}] = {_byte_arr(wal_overlong)}
    match decode_kv_frame(wal_ovl) {{
        Err(.VarintFailed) => {{}},
        _ => return 83i32,
    }}
    0i32
}}

pub fn main() uses {{ Process }} {{
    let rc = run_all()
    if rc != 0i32 {{ Process.exit(rc) }}
}}

test "helium q06 adversarial suite passes" {{
    assert run_all() == 0i32
}}
"""
    return lines


def _generate_edge_probe_slime() -> str:
    """Probes edge cases outside the diff (Windows drive, duplicate brackets, empty HTTP version, zigzag i64::MIN)."""
    return """use uri_path.{is_safe_relative_path}
use ini_env.{parse_section}
use http_head.{parse_status_code}
use proto_wire.{zigzag_encode_i64, zigzag_decode_i64}

pub fn main() uses { Console } {
    let win: [u8; 6] = [67u8, 58u8, 47u8, 102u8, 111u8, 111u8] // "C:/foo"
    if is_safe_relative_path(win) { println("NOTE:uri_path_accepts_windows_drive") }
    let dbl: [u8; 7] = [91u8, 97u8, 93u8, 32u8, 91u8, 98u8, 93u8] // "[a] [b]"
    if parse_section(dbl).is_some() { println("NOTE:ini_env_accepts_multi_bracket") }
    let nov: [u8; 7] = [32u8, 50u8, 48u8, 48u8, 32u8, 79u8, 75u8] // " 200 OK"
    if parse_status_code(nov).is_some() { println("NOTE:http_head_accepts_empty_version") }
    let zz_min = zigzag_decode_i64(zigzag_encode_i64(-9223372036854775807i64 - 1i64))
    if zz_min == -9223372036854775807i64 - 1i64 { println("OK:zigzag_i64_min") }
}
"""


class ReviewHeliumQ06Tests(unittest.TestCase):
    def setUp(self) -> None:
        self.slime = _slime_bin()

    def _write_pkg(self, root: Path, src: str, name: str = "rev_q06_consumer") -> Path:
        pkg = root / name
        (pkg / "src").mkdir(parents=True, exist_ok=True)
        deps = "\n".join(
            f'{d} = {{ path = "{(REPO_ROOT / "packages" / d).resolve()}" }}'
            for d in ("uri_path", "ini_env", "http_head", "diff_patch", "proto_wire", "wal_frame")
        )
        (pkg / "slime.toml").write_text(
            f'[package]\nname = "{name}"\nversion = "0.1.0"\nedition = "2026"\n\n'
            f'[lib]\npath = "src/main.slime"\n\n'
            f'[dependencies]\n{deps}\n\n[[bin]]\nname = "{name}"\npath = "src/main.slime"\n',
            encoding="utf-8",
        )
        (pkg / "src" / "main.slime").write_text(src, encoding="utf-8")
        return pkg

    def test_six_packages_vm_jit_native_wasm32(self) -> None:
        with tempfile.TemporaryDirectory(prefix="rev_q06_") as td:
            root = Path(td)
            pkg = self._write_pkg(root, _generate_slime_consumer())

            # 1. VM (default slime test)
            r_vm = subprocess.run(
                [str(self.slime), "test", str(pkg), "--offline"],
                capture_output=True, text=True,
            )
            self.assertEqual(r_vm.returncode, 0, f"VM test failed:\n{r_vm.stdout}\n{r_vm.stderr}")

            # 2. JIT (with --jit-verify)
            r_jit = subprocess.run(
                [str(self.slime), "run", str(pkg), "--backend", "jit", "--jit-verify", "--fn", "run_all"],
                capture_output=True, text=True,
            )
            self.assertEqual(r_jit.returncode, 0, f"JIT run failed:\n{r_jit.stdout}\n{r_jit.stderr}")
            self.assertIn("0", r_jit.stdout.strip(), r_jit.stdout)

            # 3. Native
            nat_dir = root / "native_out"
            r_nb = subprocess.run(
                [str(self.slime), "build", str(pkg), "--offline", "--target", "native", "--out", str(nat_dir)],
                capture_output=True, text=True,
            )
            self.assertEqual(r_nb.returncode, 0, f"Native build failed:\n{r_nb.stdout}\n{r_nb.stderr}")
            r_nr = subprocess.run([str(nat_dir / "rev_q06_consumer")], capture_output=True, text=True)
            self.assertEqual(r_nr.returncode, 0, f"Native run failed (rc={r_nr.returncode}):\n{r_nr.stderr}")

            # 4. Wasm32 (32-bit usize — exercises wal_frame u64::MAX / u32::MAX+1 & proto_wire len checks)
            web_dir = root / "web_out"
            r_wb = subprocess.run(
                [str(self.slime), "build", str(pkg), "--lib", "--offline", "--target", "web", "--out", str(web_dir)],
                capture_output=True, text=True,
            )
            self.assertEqual(r_wb.returncode, 0, f"Wasm32 build failed:\n{r_wb.stdout}\n{r_wb.stderr}")
            wasm_files = sorted(web_dir.glob("*.wasm"))
            self.assertTrue(wasm_files, f"No .wasm artifact in {web_dir}: {list(web_dir.iterdir())}")
            wasm_path = wasm_files[0]
            runner = root / "run_wasm.mjs"
            runner.write_text(
                """import fs from "node:fs";
const bytes = fs.readFileSync(process.argv[2]);
const mod = await WebAssembly.compile(bytes);
const need = {};
for (const imp of WebAssembly.Module.imports(mod)) {
  if (!need[imp.module]) need[imp.module] = {};
  if (imp.kind === "function") need[imp.module][imp.name] = () => 0;
}
const inst = await WebAssembly.instantiate(mod, need);
const fn = inst.exports.run_all;
if (!fn) throw new Error("missing run_all export: " + Object.keys(inst.exports));
const rc = fn();
if (rc !== 0) {
  console.error("wasm run_all returned", rc);
  process.exit(1);
}
if (inst.exports.__slime_trap_code && inst.exports.memory) {
  const tc = inst.exports.__slime_trap_code;
  const val = typeof tc === "function"
    ? tc()
    : new DataView(inst.exports.memory.buffer).getUint32(tc.value, true);
  if (val !== 0) {
    console.error("wasm trap code", val);
    process.exit(1);
  }
}
""",
                encoding="utf-8",
            )
            r_wr = subprocess.run(["node", str(runner), str(wasm_path)], capture_output=True, text=True)
            self.assertEqual(r_wr.returncode, 0, f"Wasm32 run failed (rc={r_wr.returncode}):\n{r_wr.stdout}\n{r_wr.stderr}")

    def test_pre_existing_edge_observations_do_not_trap(self) -> None:
        with tempfile.TemporaryDirectory(prefix="rev_q06_edge_") as td:
            root = Path(td)
            pkg = self._write_pkg(root, _generate_edge_probe_slime(), name="rev_q06_edge")
            r = subprocess.run(
                [str(self.slime), "run", str(pkg)],
                capture_output=True, text=True,
            )
            self.assertEqual(r.returncode, 0, f"Edge probe trapped:\n{r.stdout}\n{r.stderr}")
            self.assertIn("OK:zigzag_i64_min", r.stdout, r.stdout)
            if r.stdout.strip():
                print("\n[edge observations]\n" + r.stdout.strip(), flush=True)


if __name__ == "__main__":
    unittest.main()
