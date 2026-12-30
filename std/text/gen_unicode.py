#!/usr/bin/env python3
"""Generate compact, deterministic Unicode 17.0.0 data tables for std/text and std/utf8.slime.

Usage:
    python3 std/text/gen_unicode.py --ucd-dir /path/to/ucd17 [--update-utf8]

Required input files in --ucd-dir (Unicode 17.0.0):
  UnicodeData.txt, SpecialCasing.txt, CaseFolding.txt,
  DerivedNormalizationProps.txt, EastAsianWidth.txt, LineBreak.txt,
  DerivedCoreProperties.txt, PropList.txt, emoji-data.txt,
  GraphemeBreakProperty.txt, allkeys.txt
"""

from __future__ import annotations

import argparse
import hashlib
import os
import re
from pathlib import Path

B64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_"

REQUIRED_FILES = [
    "UnicodeData.txt",
    "SpecialCasing.txt",
    "CaseFolding.txt",
    "DerivedNormalizationProps.txt",
    "EastAsianWidth.txt",
    "LineBreak.txt",
    "DerivedCoreProperties.txt",
    "PropList.txt",
    "emoji-data.txt",
    "GraphemeBreakProperty.txt",
    "allkeys.txt",
]

# GCB enum codes matching std/utf8.slime GcbClass
GCB_CODES = {
    "Other": 0,
    "CR": 1,
    "LF": 2,
    "Control": 3,
    "Extend": 4,
    "ZWJ": 5,
    "Regional_Indicator": 6,
    "Prepend": 7,
    "SpacingMark": 8,
    "L": 9,
    "V": 10,
    "T": 11,
    "LV": 12,
    "LVT": 13,
}

# LineBreak class codes (0..48, fits in 6 bits)
LB_CLASSES = [
    "XX", "AI", "AK", "AL", "AP", "AS", "B2", "BA", "BB", "BK",
    "CB", "CJ", "CL", "CM", "CP", "CR", "EB", "EM", "EX", "GL",
    "H2", "H3", "HH", "HL", "HY", "ID", "IN", "IS", "JL", "JT",
    "JV", "LF", "NL", "NS", "NU", "OP", "PO", "PR", "QU", "RI",
    "SA", "SG", "SP", "SY", "VF", "VI", "WJ", "ZW", "ZWJ",
]
LB_CODE = {name: i for i, name in enumerate(LB_CLASSES)}


def enc_u(val: int, nchars: int) -> str:
    assert 0 <= val < (1 << (6 * nchars)), f"value {val} out of range for {nchars} chars"
    return "".join(B64[(val >> (6 * (nchars - 1 - i))) & 63] for i in range(nchars))


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def parse_cp_range(s: str) -> tuple[int, int]:
    if ".." in s:
        a, b = s.split("..", 1)
        return int(a, 16), int(b, 16)
    v = int(s, 16)
    return v, v


def merge_ranges(rows: list[tuple[int, int, int]]) -> list[tuple[int, int, int]]:
    rows = sorted(rows)
    out: list[tuple[int, int, int]] = []
    for lo, hi, val in rows:
        if out and out[-1][2] == val and out[-1][1] + 1 == lo:
            out[-1] = (out[-1][0], hi, val)
        else:
            out.append((lo, hi, val))
    return out


def split_ranges(rows: list[tuple[int, int, int]], max_span: int) -> list[tuple[int, int, int]]:
    out: list[tuple[int, int, int]] = []
    for lo, hi, val in rows:
        cur = lo
        while cur <= hi:
            end = min(hi, cur + max_span - 1)
            out.append((cur, end, val))
            cur = end + 1
    return out


def parse_prop_ranges(path: Path, prop: str | None = None, third: str | None = None) -> list[tuple[int, int, str]]:
    rows: list[tuple[int, int, str]] = []
    with path.open() as f:
        for line in f:
            s = line.split("#", 1)[0].strip()
            if not s:
                continue
            parts = [p.strip() for p in s.split(";")]
            if prop is not None and (len(parts) < 2 or parts[1] != prop):
                continue
            if third is not None and (len(parts) < 3 or parts[2] != third):
                continue
            lo, hi = parse_cp_range(parts[0])
            val = parts[2] if third is not None else (parts[1] if len(parts) > 1 else "")
            rows.append((lo, hi, val))
    return rows


def wrap_str(s: str, width: int = 96) -> str:
    # Single Slime string literal without embedded newlines; keep compact lines via +?
    # Actually Slime may not fold `+` at compile time, so emit one plain literal per table.
    return f'"{s}"'


def parse_unicode_data(path: Path):
    gc_by_cp: dict[int, str] = {}
    ccc_by_cp: dict[int, int] = {}
    canon_decomp: dict[int, list[int]] = {}
    compat_decomp: dict[int, list[int]] = {}
    simple_upper: dict[int, int] = {}
    simple_lower: dict[int, int] = {}
    simple_title: dict[int, int] = {}
    range_start: tuple[int, str] | None = None

    with path.open() as f:
        for line in f:
            p = line.rstrip("\n").split(";")
            cp = int(p[0], 16)
            name = p[1]
            gc = p[2]
            if name.endswith(", First>"):
                range_start = (cp, gc)
                continue
            if name.endswith(", Last>"):
                assert range_start is not None
                for c in range(range_start[0], cp + 1):
                    gc_by_cp[c] = gc
                range_start = None
                continue
            gc_by_cp[cp] = gc
            ccc = int(p[3])
            if ccc:
                ccc_by_cp[cp] = ccc
            if p[5]:
                toks = p[5].split()
                if toks[0].startswith("<"):
                    compat_decomp[cp] = [int(x, 16) for x in toks[1:]]
                else:
                    canon_decomp[cp] = [int(x, 16) for x in toks]
            if p[12]:
                simple_upper[cp] = int(p[12], 16)
            if p[13]:
                simple_lower[cp] = int(p[13], 16)
            if p[14]:
                simple_title[cp] = int(p[14], 16)
    return gc_by_cp, ccc_by_cp, canon_decomp, compat_decomp, simple_upper, simple_lower, simple_title


def encode_simple_case_runs(mapping: dict[int, int]) -> tuple[str, int]:
    """Encode cp -> target as 9-char base64 records:
    (start: 21, count_m1: 8, step_is_2: 1, delta_signed_22: 22) = 52 bits <= 54 bits (9 chars).
    """
    items = sorted(mapping.items())
    out = []
    i = 0
    while i < len(items):
        cp0, t0 = items[i]
        d0 = t0 - cp0
        step = 1
        j = i + 1
        if j < len(items) and items[j][0] == cp0 + 1 and items[j][1] - items[j][0] == d0:
            while j < len(items) and j - i < 256 and items[j][0] == cp0 + (j - i) and items[j][1] - items[j][0] == d0:
                j += 1
        elif j < len(items) and items[j][0] == cp0 + 2 and items[j][1] - items[j][0] == d0:
            step = 2
            while j < len(items) and j - i < 256 and items[j][0] == cp0 + 2 * (j - i) and items[j][1] - items[j][0] == d0:
                j += 1
        count_m1 = (j - i) - 1
        delta_enc = d0 + (1 << 21)
        assert 0 <= delta_enc < (1 << 22), f"delta overflow {d0}"
        packed = (cp0 << 31) | (count_m1 << 23) | ((1 if step == 2 else 0) << 22) | delta_enc
        out.append(enc_u(packed, 9))
        i = j
    return "".join(out), len(out)


def encode_bool_ranges(cps: set[int]) -> tuple[str, int]:
    rows: list[tuple[int, int, int]] = []
    for cp in sorted(cps):
        if rows and rows[-1][1] + 1 == cp:
            rows[-1] = (rows[-1][0], cp, 1)
        else:
            rows.append((cp, cp, 1))
    rows = split_ranges(rows, 512)  # len_m1 fits in 9 bits -> 21 + 9 = 30 bits (5 chars)
    return "".join(enc_u((lo << 9) | (hi - lo), 5) for lo, hi, _ in rows), len(rows)


def encode_val_ranges(rows: list[tuple[int, int, int]], len_bits: int, val_bits: int) -> tuple[str, int]:
    max_span = 1 << len_bits
    total_bits = 21 + len_bits + val_bits
    nchars = (total_bits + 5) // 6
    srows = split_ranges(merge_ranges(rows), max_span)
    buf = []
    for lo, hi, val in srows:
        assert 0 <= val < (1 << val_bits)
        packed = (lo << (len_bits + val_bits)) | ((hi - lo) << val_bits) | val
        buf.append(enc_u(packed, nchars))
    return "".join(buf), len(srows)


def gen_uax29_tables(ucd: Path):
    gcb_raw = parse_prop_ranges(ucd / "GraphemeBreakProperty.txt")
    gcb_rows: list[tuple[int, int, int]] = []
    for lo, hi, cls in gcb_raw:
        # Handle CR, LF, ZWJ, RI, and Hangul L/V/T/LV/LVT algorithmically in code;
        # keep non-Hangul L/V/T (e.g., Kirat Rai vowel signs U+16D63, U+16D67..=U+16D6A).
        if cls in ("CR", "LF", "ZWJ", "Regional_Indicator", "LV", "LVT"):
            continue
        if cls in ("L", "V", "T"):
            for cp in range(lo, hi + 1):
                if (0x1100 <= cp <= 0x11FF) or (0xA960 <= cp <= 0xA97C) or (0xD7B0 <= cp <= 0xD7FB):
                    continue
                gcb_rows.append((cp, cp, GCB_CODES[cls]))
            continue
        gcb_rows.append((lo, hi, GCB_CODES[cls]))
    gcb_b64, gcb_n = encode_val_ranges(gcb_rows, len_bits=11, val_bits=4)  # 36 bits = 6 chars

    ep_set: set[int] = set()
    for lo, hi, _ in parse_prop_ranges(ucd / "emoji-data.txt", prop="Extended_Pictographic"):
        ep_set.update(range(lo, hi + 1))
    ep_b64, ep_n = encode_bool_ranges(ep_set)  # 30 bits = 5 chars

    incb_cons: set[int] = set()
    for lo, hi, _ in parse_prop_ranges(ucd / "DerivedCoreProperties.txt", prop="InCB", third="Consonant"):
        incb_cons.update(range(lo, hi + 1))
    incb_link: list[int] = []
    for lo, hi, _ in parse_prop_ranges(ucd / "DerivedCoreProperties.txt", prop="InCB", third="Linker"):
        incb_link.extend(range(lo, hi + 1))
    incb_link.sort()
    cons_b64, cons_n = encode_bool_ranges(incb_cons)

    # Sanity-check the InCB=Extend identity exploited to avoid storing InCB=Extend!
    gcb_ext: set[int] = set()
    for lo, hi, cls in gcb_raw:
        if cls == "Extend":
            gcb_ext.update(range(lo, hi + 1))
    incb_ext: set[int] = set()
    for lo, hi, _ in parse_prop_ranges(ucd / "DerivedCoreProperties.txt", prop="InCB", third="Extend"):
        incb_ext.update(range(lo, hi + 1))
    link_set = set(incb_link)
    derived_ext = {cp for cp in gcb_ext if cp != 0x200C and cp not in link_set} | {0x200D}
    assert derived_ext == incb_ext, (
        f"InCB=Extend identity drifted: extra={derived_ext - incb_ext}, missing={incb_ext - derived_ext}"
    )

    return gcb_b64, gcb_n, ep_b64, ep_n, cons_b64, cons_n, incb_link


def build_utf8_snippet(ucd: Path) -> str:
    gcb_b64, gcb_n, ep_b64, ep_n, cons_b64, cons_n, incb_link = gen_uax29_tables(ucd)
    link_expr = " || ".join(f"cp == 0x{cp:04x}u32" for cp in incb_link)
    return f"""// BEGIN GENERATED UAX29_17 (std/text/gen_unicode.py)
// GCB: {gcb_n} ranges x 6 chars (21b start, 11b len-1, 4b class)
// EP:  {ep_n} ranges x 5 chars (21b start, 9b len-1)
// InCB=Consonant: {cons_n} ranges x 5 chars; InCB=Linker: {len(incb_link)} scalars
@no_alloc
fn uax29_b64(b: u8) -> u32 {{
    if b >= 65u8 && b <= 90u8 {{ return (b - 65u8).to_u32() }}
    if b >= 97u8 && b <= 122u8 {{ return (b - 71u8).to_u32() }}
    if b >= 48u8 && b <= 57u8 {{ return (b + 4u8).to_u32() }}
    if b == 45u8 {{ return 62u32 }}
    63u32
}}

@no_alloc
fn uax29_has_range5(tbl: [u8], count: usize, cp: u32) -> bool {{
    let mut lo = 0usize
    let mut hi = count
    while lo < hi {{
        let mid = lo + (hi - lo) / 2usize
        let o = mid * 5usize
        let v = (uax29_b64(tbl[o]) << 24u32) |
            (uax29_b64(tbl[o + 1usize]) << 18u32) |
            (uax29_b64(tbl[o + 2usize]) << 12u32) |
            (uax29_b64(tbl[o + 3usize]) << 6u32) |
            uax29_b64(tbl[o + 4usize])
        let s = v >> 9u32
        let e = s + (v & 511u32)
        if cp < s {{
            hi = mid
        }} else if cp > e {{
            lo = mid + 1usize
        }} else {{
            return true
        }}
    }}
    false
}}

@no_alloc
fn uax29_lookup_gcb6(tbl: [u8], count: usize, cp: u32) -> u32 {{
    let mut lo = 0usize
    let mut hi = count
    while lo < hi {{
        let mid = lo + (hi - lo) / 2usize
        let o = mid * 6usize
        let hi_w = (uax29_b64(tbl[o]) << 12u32) | (uax29_b64(tbl[o + 1usize]) << 6u32) | uax29_b64(tbl[o + 2usize])
        let lo_w = (uax29_b64(tbl[o + 3usize]) << 12u32) | (uax29_b64(tbl[o + 4usize]) << 6u32) | uax29_b64(tbl[o + 5usize])
        let s = (hi_w << 3u32) | (lo_w >> 15u32)
        let e = s + ((lo_w >> 4u32) & 2047u32)
        if cp < s {{
            hi = mid
        }} else if cp > e {{
            lo = mid + 1usize
        }} else {{
            return lo_w & 15u32
        }}
    }}
    0u32
}}

@no_alloc
pub fn is_ext_pictographic(cp: u32) -> bool {{
    let tbl = "{ep_b64}".as_bytes()
    uax29_has_range5(tbl, {ep_n}usize, cp)
}}

@no_alloc
pub fn is_incb_consonant(cp: u32) -> bool {{
    let tbl = "{cons_b64}".as_bytes()
    uax29_has_range5(tbl, {cons_n}usize, cp)
}}

@no_alloc
pub fn is_incb_linker(cp: u32) -> bool {{
    {link_expr}
}}

@no_alloc
fn uax29_gcb_code(cp: u32) -> u32 {{
    let tbl = "{gcb_b64}".as_bytes()
    uax29_lookup_gcb6(tbl, {gcb_n}usize, cp)
}}
// END GENERATED UAX29_17"""


def write_data_case(ucd: Path, out_dir: Path, gc_by_cp, simple_upper, simple_lower, simple_title, hashes: dict[str, str]):
    # Filter simple mappings to exclude ones overridden unconditionally by SpecialCasing.
    uncond_lower: dict[int, list[int]] = {}
    uncond_upper: dict[int, list[int]] = {}
    uncond_title: dict[int, list[int]] = {}
    with (ucd / "SpecialCasing.txt").open() as f:
        for line in f:
            s = line.split("#", 1)[0].strip()
            if not s:
                continue
            p = [x.strip() for x in s.split(";")]
            cond = p[4] if len(p) >= 5 else ""
            if cond:
                continue
            cp = int(p[0], 16)
            lo_seq = [int(x, 16) for x in p[1].split()]
            ti_seq = [int(x, 16) for x in p[2].split()]
            up_seq = [int(x, 16) for x in p[3].split()]
            if lo_seq != [simple_lower.get(cp, cp)]:
                uncond_lower[cp] = lo_seq
            if ti_seq != [simple_title.get(cp, cp)]:
                uncond_title[cp] = ti_seq
            if up_seq != [simple_upper.get(cp, cp)]:
                uncond_upper[cp] = up_seq

    # CaseFolding C, F, S, T
    fold_c: dict[int, int] = {}
    fold_f: dict[int, list[int]] = {}
    with (ucd / "CaseFolding.txt").open() as f:
        for line in f:
            s = line.split("#", 1)[0].strip()
            if not s:
                continue
            p = [x.strip() for x in s.split(";")]
            cp = int(p[0], 16)
            status = p[1]
            seq = [int(x, 16) for x in p[2].split()]
            if status == "C":
                assert len(seq) == 1
                fold_c[cp] = seq[0]
            elif status == "F":
                fold_f[cp] = seq

    lo_b64, lo_n = encode_simple_case_runs(simple_lower)
    up_b64, up_n = encode_simple_case_runs(simple_upper)
    ti_b64, ti_n = encode_simple_case_runs(simple_title)
    fc_b64, fc_n = encode_simple_case_runs(fold_c)

    def encode_multi(m: dict[int, list[int]]) -> tuple[str, int]:
        # Format: 4-char match arms or flat pool: (cp:21, off:12, len:3) = 36 bits = 6 chars + pool of 4-char (21-bit) scalars.
        idx = []
        pool = []
        for cp in sorted(m):
            seq = m[cp]
            assert 1 <= len(seq) <= 7
            idx.append(enc_u((cp << 15) | (len(pool) << 3) | len(seq), 6))
            for sc in seq:
                pool.append(enc_u(sc, 4))
        return "".join(idx), len(idx), "".join(pool)

    # Note: encode_multi returns (idx_b64, count, pool_b64).
    ul_idx, ul_n, ul_pool = encode_multi(uncond_lower)
    uu_idx, uu_n, uu_pool = encode_multi(uncond_upper)
    ut_idx, ut_n, ut_pool = encode_multi(uncond_title)
    ff_idx, ff_n, ff_pool = encode_multi(fold_f)

    # Conditional properties: Cased, Case_Ignorable, Soft_Dotted, CCC=230 (Above), CCC=0
    cased: set[int] = set()
    for lo, hi, _ in parse_prop_ranges(ucd / "DerivedCoreProperties.txt", prop="Cased"):
        cased.update(range(lo, hi + 1))
    case_ign: set[int] = set()
    for lo, hi, _ in parse_prop_ranges(ucd / "DerivedCoreProperties.txt", prop="Case_Ignorable"):
        case_ign.update(range(lo, hi + 1))
    soft_dot: set[int] = set()
    for lo, hi, _ in parse_prop_ranges(ucd / "PropList.txt", prop="Soft_Dotted"):
        soft_dot.update(range(lo, hi + 1))

    cased_b64, cased_n = encode_bool_ranges(cased)
    ci_b64, ci_n = encode_bool_ranges(case_ign)
    sd_b64, sd_n = encode_bool_ranges(soft_dot)

    # Also CCC == 230 and CCC > 0 for Lithuanian / Turkish context rules (reuse norm ccc if desired,
    # keep tiny standalone lists here so case doesn't pull in full norm data!).
    ccc_230: set[int] = set()
    ccc_nz: set[int] = set()
    with (ucd / "UnicodeData.txt").open() as f:
        for line in f:
            p = line.rstrip("\n").split(";")
            c = int(p[3])
            if c:
                cp = int(p[0], 16)
                ccc_nz.add(cp)
                if c == 230:
                    ccc_230.add(cp)
    ccc230_b64, ccc230_n = encode_bool_ranges(ccc_230)
    cccnz_b64, cccnz_n = encode_bool_ranges(ccc_nz)

    text = f"""//! Generated Unicode 17.0.0 case mapping, case folding, and context property tables.
//! Source: gen_unicode.py
//! UnicodeData.txt sha256: {hashes['UnicodeData.txt']}
//! SpecialCasing.txt sha256: {hashes['SpecialCasing.txt']}
//! CaseFolding.txt sha256: {hashes['CaseFolding.txt']}
//! DerivedCoreProperties.txt sha256: {hashes['DerivedCoreProperties.txt']}
//! PropList.txt sha256: {hashes['PropList.txt']}

use std.text.decode.{{find_run_map, find_multi_map, has_range5}}

@no_alloc
pub fn simple_lower(cp: u32) -> u32 {{
    find_run_map("{lo_b64}".as_bytes(), {lo_n}usize, cp)
}}

@no_alloc
pub fn simple_upper(cp: u32) -> u32 {{
    find_run_map("{up_b64}".as_bytes(), {up_n}usize, cp)
}}

@no_alloc
pub fn simple_title(cp: u32) -> u32 {{
    find_run_map("{ti_b64}".as_bytes(), {ti_n}usize, cp)
}}

@no_alloc
pub fn casefold_common(cp: u32) -> u32 {{
    find_run_map("{fc_b64}".as_bytes(), {fc_n}usize, cp)
}}

@no_alloc
pub fn special_lower_into(cp: u32, mut out: [u32]) -> usize {{
    find_multi_map("{ul_idx}".as_bytes(), {ul_n}usize, "{ul_pool}".as_bytes(), cp, mut out)
}}

@no_alloc
pub fn special_upper_into(cp: u32, mut out: [u32]) -> usize {{
    find_multi_map("{uu_idx}".as_bytes(), {uu_n}usize, "{uu_pool}".as_bytes(), cp, mut out)
}}

@no_alloc
pub fn special_title_into(cp: u32, mut out: [u32]) -> usize {{
    find_multi_map("{ut_idx}".as_bytes(), {ut_n}usize, "{ut_pool}".as_bytes(), cp, mut out)
}}

@no_alloc
pub fn casefold_full_into(cp: u32, mut out: [u32]) -> usize {{
    find_multi_map("{ff_idx}".as_bytes(), {ff_n}usize, "{ff_pool}".as_bytes(), cp, mut out)
}}

@no_alloc
pub fn is_cased(cp: u32) -> bool {{
    has_range5("{cased_b64}".as_bytes(), {cased_n}usize, cp)
}}

@no_alloc
pub fn is_case_ignorable(cp: u32) -> bool {{
    has_range5("{ci_b64}".as_bytes(), {ci_n}usize, cp)
}}

@no_alloc
pub fn is_soft_dotted(cp: u32) -> bool {{
    has_range5("{sd_b64}".as_bytes(), {sd_n}usize, cp)
}}

@no_alloc
pub fn is_ccc_230(cp: u32) -> bool {{
    has_range5("{ccc230_b64}".as_bytes(), {ccc230_n}usize, cp)
}}

@no_alloc
pub fn is_ccc_nonzero(cp: u32) -> bool {{
    has_range5("{cccnz_b64}".as_bytes(), {cccnz_n}usize, cp)
}}
"""
    # Sibling module inside `std/text` package uses `crate.decode.`.
    text = text.replace("use std.text.decode.", "use crate.decode.")
    (out_dir / "data_case.slime").write_text(text)


def write_data_norm(ucd: Path, out_dir: Path, ccc_by_cp, canon_decomp, compat_decomp, hashes: dict[str, str]):
    # CCC ranges: 21 start + 7 len_m1 + 8 ccc = 36 bits = 6 chars
    ccc_rows = [(cp, cp, c) for cp, c in sorted(ccc_by_cp.items())]
    ccc_b64, ccc_n = encode_val_ranges(ccc_rows, len_bits=7, val_bits=8)

    # Full_Composition_Exclusion
    fex: set[int] = set()
    for lo, hi, _ in parse_prop_ranges(ucd / "DerivedNormalizationProps.txt", prop="Full_Composition_Exclusion"):
        fex.update(range(lo, hi + 1))

    # Canonical decomp: max length is 2 -> (cp: 21, c0: 21, c1: 21) = 63 bits = 11 chars (c1 == 0 means len 1)
    canon_buf = []
    compose_pairs: list[tuple[int, int, int]] = []
    for cp in sorted(canon_decomp):
        seq = canon_decomp[cp]
        assert len(seq) in (1, 2)
        c0 = seq[0]
        c1 = seq[1] if len(seq) == 2 else 0
        packed = (cp << 42) | (c0 << 21) | c1
        canon_buf.append(enc_u(packed, 11))
        if len(seq) == 2 and cp not in fex:
            compose_pairs.append((c0, c1, cp))
    canon_b64 = "".join(canon_buf)
    canon_n = len(canon_buf)

    # Compose pairs sorted by (c0 << 21) | c1 -> (c0:21, c1:21, cp:21) = 63 bits = 11 chars
    compose_pairs.sort()
    comp_b64 = "".join(enc_u((c0 << 42) | (c1 << 21) | cp, 11) for c0, c1, cp in compose_pairs)
    comp_n = len(compose_pairs)

    # Compatibility decomp: split 1-to-1 runs from multi-scalar/single exceptions
    compat_1to1: dict[int, int] = {}
    compat_multi: dict[int, list[int]] = {}
    for cp, seq in sorted(compat_decomp.items()):
        if len(seq) == 1:
            compat_1to1[cp] = seq[0]
        else:
            compat_multi[cp] = seq
    c1_b64, c1_n = encode_simple_case_runs(compat_1to1)
    # Multi compat: (cp:21, off:14, len:5) = 40 bits = 7 chars; pool of 4-char scalars
    cm_idx = []
    cm_pool = []
    for cp in sorted(compat_multi):
        seq = compat_multi[cp]
        assert 2 <= len(seq) <= 31
        cm_idx.append(enc_u((cp << 19) | (len(cm_pool) << 5) | len(seq), 7))
        for sc in seq:
            cm_pool.append(enc_u(sc, 4))

    text = f"""//! Generated Unicode 17.0.0 UAX #15 normalization tables.
//! UnicodeData.txt sha256: {hashes['UnicodeData.txt']}
//! DerivedNormalizationProps.txt sha256: {hashes['DerivedNormalizationProps.txt']}

use crate.decode.{{b64_val, b64_u21, find_run_map, has_range5}}

@no_alloc
fn b64_11_pair(tbl: [u8], off: usize) -> (u32, u32, u32) {{
    // Read 63 bits packed into 11 base64 chars: [a:21][b:21][c:21]
    let d0 = b64_val(tbl[off]).to_u64()
    let d1 = b64_val(tbl[off + 1usize]).to_u64()
    let d2 = b64_val(tbl[off + 2usize]).to_u64()
    let d3 = b64_val(tbl[off + 3usize]).to_u64()
    let d4 = b64_val(tbl[off + 4usize]).to_u64()
    let d5 = b64_val(tbl[off + 5usize]).to_u64()
    let d6 = b64_val(tbl[off + 6usize]).to_u64()
    let d7 = b64_val(tbl[off + 7usize]).to_u64()
    let d8 = b64_val(tbl[off + 8usize]).to_u64()
    let d9 = b64_val(tbl[off + 9usize]).to_u64()
    let d10 = b64_val(tbl[off + 10usize]).to_u64()
    let w = (d0 << 60u32) | (d1 << 54u32) | (d2 << 48u32) | (d3 << 42u32) |
        (d4 << 36u32) | (d5 << 30u32) | (d6 << 24u32) | (d7 << 18u32) |
        (d8 << 12u32) | (d9 << 6u32) | d10
    (((w >> 42u32) & 0x1fffffu64).to_u32(), ((w >> 21u32) & 0x1fffffu64).to_u32(), (w & 0x1fffffu64).to_u32())
}}

@no_alloc
pub fn norm_ccc(cp: u32) -> u8 {{
    let tbl = "{ccc_b64}".as_bytes()
    let mut lo = 0usize
    let mut hi = {ccc_n}usize
    while lo < hi {{
        let mid = lo + (hi - lo) / 2usize
        let o = mid * 6usize
        let hw = (b64_val(tbl[o]) << 12u32) | (b64_val(tbl[o + 1usize]) << 6u32) | b64_val(tbl[o + 2usize])
        let lw = (b64_val(tbl[o + 3usize]) << 12u32) | (b64_val(tbl[o + 4usize]) << 6u32) | b64_val(tbl[o + 5usize])
        let s = (hw << 3u32) | (lw >> 15u32)
        let e = s + ((lw >> 8u32) & 127u32)
        if cp < s {{
            hi = mid
        }} else if cp > e {{
            lo = mid + 1usize
        }} else {{
            return (lw & 255u32).to_u8()
        }}
    }}
    0u8
}}

/// Returns canonical non-Hangul decomposition length (0, 1, or 2), writing into `out[0..2]`.
@no_alloc
pub fn canon_decomp_into(cp: u32, mut out: [u32]) -> usize {{
    let tbl = "{canon_b64}".as_bytes()
    let mut lo = 0usize
    let mut hi = {canon_n}usize
    while lo < hi {{
        let mid = lo + (hi - lo) / 2usize
        let o = mid * 11usize
        let (k, c0, c1) = b64_11_pair(tbl, o)
        if cp < k {{
            hi = mid
        }} else if cp > k {{
            lo = mid + 1usize
        }} else {{
            out[0] = c0
            if c1 == 0u32 {{
                return 1usize
            }}
            out[1] = c1
            return 2usize
        }}
    }}
    0usize
}}

/// Returns compatibility non-Hangul decomposition length (0 if none), writing into `out`.
@no_alloc
pub fn compat_decomp_into(cp: u32, mut out: [u32]) -> usize {{
    let mapped = find_run_map("{c1_b64}".as_bytes(), {c1_n}usize, cp)
    if mapped != cp {{
        out[0] = mapped
        return 1usize
    }}
    let idx = "{''.join(cm_idx)}".as_bytes()
    let pool = "{''.join(cm_pool)}".as_bytes()
    let mut lo = 0usize
    let mut hi = {len(cm_idx)}usize
    while lo < hi {{
        let mid = lo + (hi - lo) / 2usize
        let o = mid * 7usize
        let w = (b64_val(idx[o]).to_u64() << 36u32) |
            (b64_val(idx[o + 1usize]).to_u64() << 30u32) |
            (b64_val(idx[o + 2usize]).to_u64() << 24u32) |
            (b64_val(idx[o + 3usize]).to_u64() << 18u32) |
            (b64_val(idx[o + 4usize]).to_u64() << 12u32) |
            (b64_val(idx[o + 5usize]).to_u64() << 6u32) |
            b64_val(idx[o + 6usize]).to_u64()
        let k = ((w >> 19u32) & 0x1fffffu64).to_u32()
        if cp < k {{
            hi = mid
        }} else if cp > k {{
            lo = mid + 1usize
        }} else {{
            let poff = ((w >> 5u32) & 0x3fffu64).to_usize()
            let plen = (w & 0x1fu64).to_usize()
            for i in 0usize..plen {{
                out[i] = b64_u21(pool, (poff + i) * 4usize)
            }}
            return plen
        }}
    }}
    0usize
}}

/// Looks up non-Hangul canonical composition `(c0, c1) -> cp`, or `0` if excluded/absent.
@no_alloc
pub fn canon_compose(c0: u32, c1: u32) -> u32 {{
    let key = (c0.to_u64() << 21u32) | c1.to_u64()
    let tbl = "{comp_b64}".as_bytes()
    let mut lo = 0usize
    let mut hi = {comp_n}usize
    while lo < hi {{
        let mid = lo + (hi - lo) / 2usize
        let o = mid * 11usize
        let (a, b, cp) = b64_11_pair(tbl, o)
        let mk = (a.to_u64() << 21u32) | b.to_u64()
        if key < mk {{
            hi = mid
        }} else if key > mk {{
            lo = mid + 1usize
        }} else {{
            return cp
        }}
    }}
    0u32
}}
"""
    (out_dir / "data_norm.slime").write_text(text)


def write_data_width(ucd: Path, out_dir: Path, gc_by_cp, hashes: dict[str, str]):
    eaw_wf: set[int] = set()
    eaw_h: set[int] = set()
    eaw_a: set[int] = set()
    for lo, hi, cls in parse_prop_ranges(ucd / "EastAsianWidth.txt"):
        if cls in ("W", "F"):
            eaw_wf.update(range(lo, hi + 1))
        elif cls == "H":
            eaw_h.update(range(lo, hi + 1))
        elif cls == "A":
            eaw_a.update(range(lo, hi + 1))
    zw: set[int] = {cp for cp, gc in gc_by_cp.items() if gc in ("Mn", "Me", "Cf", "Cc")}
    # Include Hangul Jamo medial/final (0x1160..=0x11FF) and default-ignorable zero-width?
    # Note: 0x00AD soft hyphen is Cf -> 0; U+1160..=0x11FF are Hangul V/T -> 0 when displayed after L.
    zw.update(range(0x1160, 0x1200))
    epres: set[int] = set()
    for lo, hi, _ in parse_prop_ranges(ucd / "emoji-data.txt", prop="Emoji_Presentation"):
        epres.update(range(lo, hi + 1))

    wf_b64, wf_n = encode_bool_ranges(eaw_wf)
    h_b64, h_n = encode_bool_ranges(eaw_h)
    a_b64, a_n = encode_bool_ranges(eaw_a)
    zw_b64, zw_n = encode_bool_ranges(zw)
    epr_b64, epr_n = encode_bool_ranges(epres)

    text = f"""//! Generated Unicode 17.0.0 East Asian Width, zero-width, and Emoji_Presentation tables.
//! EastAsianWidth.txt sha256: {hashes['EastAsianWidth.txt']}
//! UnicodeData.txt sha256: {hashes['UnicodeData.txt']}
//! emoji-data.txt sha256: {hashes['emoji-data.txt']}

use crate.decode.{{has_range5}}

@no_alloc
pub fn is_eaw_wide_or_full(cp: u32) -> bool {{
    has_range5("{wf_b64}".as_bytes(), {wf_n}usize, cp)
}}

@no_alloc
pub fn is_eaw_halfwidth(cp: u32) -> bool {{
    has_range5("{h_b64}".as_bytes(), {h_n}usize, cp)
}}

@no_alloc
pub fn is_eaw_ambiguous(cp: u32) -> bool {{
    has_range5("{a_b64}".as_bytes(), {a_n}usize, cp)
}}

@no_alloc
pub fn is_zero_width_scalar(cp: u32) -> bool {{
    has_range5("{zw_b64}".as_bytes(), {zw_n}usize, cp)
}}

@no_alloc
pub fn is_emoji_presentation(cp: u32) -> bool {{
    has_range5("{epr_b64}".as_bytes(), {epr_n}usize, cp)
}}
"""
    (out_dir / "data_width.slime").write_text(text)


def write_data_linebreak(ucd: Path, out_dir: Path, gc_by_cp, hashes: dict[str, str]):
    lb_raw = parse_prop_ranges(ucd / "LineBreak.txt")
    # Default for unassigned/missing is XX; omit Hangul H2/H3 (computed algorithmically).
    lb_rows: list[tuple[int, int, int]] = []
    for lo, hi, cls in lb_raw:
        if cls in ("H2", "H3"):
            continue
        lb_rows.append((lo, hi, LB_CODE[cls]))
    lb_b64, lb_n = encode_val_ranges(lb_rows, len_bits=9, val_bits=6)  # 36 bits = 6 chars

    # General_Category subsets needed by UAX #14 LB1, LB15a, LB15b, LB28a:
    # - SA with Mn/Mc -> CM (LB1)
    # - QU with Pi (LB15a) / Pf (LB15b)
    # - Unassigned (Cn) with Extended_Pictographic -> LB30b
    # - EastAsian F/W/H -> LB30 (reuse data_width!)
    # - LineBreakTest LB28a uses InCB? No, AK/AP/AS/VI/VF are in LineBreak.txt directly!
    #   (U+25CC dotted circle is AL in LineBreak.txt and treated specially in LB28a!)
    gc_mn_mc: set[int] = {cp for cp, gc in gc_by_cp.items() if gc in ("Mn", "Mc")}
    gc_pi: set[int] = {cp for cp, gc in gc_by_cp.items() if gc == "Pi"}
    gc_pf: set[int] = {cp for cp, gc in gc_by_cp.items() if gc == "Pf"}
    ep_set: set[int] = set()
    for lo, hi, _ in parse_prop_ranges(ucd / "emoji-data.txt", prop="Extended_Pictographic"):
        ep_set.update(range(lo, hi + 1))
    ep_unassigned: set[int] = {cp for cp in ep_set if cp not in gc_by_cp}

    mnmc_b64, mnmc_n = encode_bool_ranges(gc_mn_mc)
    pi_b64, pi_n = encode_bool_ranges(gc_pi)
    pf_b64, pf_n = encode_bool_ranges(gc_pf)
    epu_b64, epu_n = encode_bool_ranges(ep_unassigned)

    text = f"""//! Generated Unicode 17.0.0 UAX #14 Line_Break property tables.
//! LineBreak.txt sha256: {hashes['LineBreak.txt']}
//! UnicodeData.txt sha256: {hashes['UnicodeData.txt']}
//! emoji-data.txt sha256: {hashes['emoji-data.txt']}

use crate.decode.{{b64_val, has_range5}}

@no_alloc
pub fn raw_lb_class(cp: u32) -> u8 {{
    if cp >= 0xac00u32 && cp <= 0xd7a3u32 {{
        if ((cp - 0xac00u32) % 28u32) == 0u32 {{ return {LB_CODE['H2']}u8 }}
        return {LB_CODE['H3']}u8
    }}
    let tbl = "{lb_b64}".as_bytes()
    let mut lo = 0usize
    let mut hi = {lb_n}usize
    while lo < hi {{
        let mid = lo + (hi - lo) / 2usize
        let o = mid * 6usize
        let hw = (b64_val(tbl[o]) << 12u32) | (b64_val(tbl[o + 1usize]) << 6u32) | b64_val(tbl[o + 2usize])
        let lw = (b64_val(tbl[o + 3usize]) << 12u32) | (b64_val(tbl[o + 4usize]) << 6u32) | b64_val(tbl[o + 5usize])
        let s = (hw << 3u32) | (lw >> 15u32)
        let e = s + ((lw >> 6u32) & 511u32)
        if cp < s {{
            hi = mid
        }} else if cp > e {{
            lo = mid + 1usize
        }} else {{
            return (lw & 63u32).to_u8()
        }}
    }}
    {LB_CODE['XX']}u8
}}

@no_alloc
pub fn is_gc_mn_mc(cp: u32) -> bool {{
    has_range5("{mnmc_b64}".as_bytes(), {mnmc_n}usize, cp)
}}

@no_alloc
pub fn is_gc_pi(cp: u32) -> bool {{
    has_range5("{pi_b64}".as_bytes(), {pi_n}usize, cp)
}}

@no_alloc
pub fn is_gc_pf(cp: u32) -> bool {{
    has_range5("{pf_b64}".as_bytes(), {pf_n}usize, cp)
}}

@no_alloc
pub fn is_ext_pict_unassigned(cp: u32) -> bool {{
    has_range5("{epu_b64}".as_bytes(), {epu_n}usize, cp)
}}
"""
    (out_dir / "data_linebreak.slime").write_text(text)


def write_data_ducet(ucd: Path, out_dir: Path, hashes: dict[str, str]):
    # Pack each CE into u32: (var:1 << 30) | (p:16 << 14) | (s:9 << 5) | t:5
    def pack_ce(v: int, p: int, s: int, t: int) -> int:
        assert 0 <= p <= 0xFFFF and 0 <= s <= 0x1FF and 0 <= t <= 0x1F and v in (0, 1)
        return (v << 30) | (p << 14) | (s << 5) | t

    single_map: dict[int, int] = {}
    multi_map: dict[int, list[int]] = {}
    contractions: list[tuple[tuple[int, ...], list[int]]] = []
    implicit_ranges: list[tuple[int, int, int]] = []

    with (ucd / "allkeys.txt").open() as f:
        for line in f:
            if line.startswith("@implicitweights"):
                parts = line.split("#", 1)[0].strip().split()
                lo, hi = parse_cp_range(parts[1].rstrip(";"))
                base = int(parts[2], 16)
                implicit_ranges.append((lo, hi, base))
                continue
            s = line.split("#", 1)[0].strip()
            if not s or s.startswith("@"):
                continue
            cps_s, ces_s = s.split(";", 1)
            cps = tuple(int(x, 16) for x in cps_s.strip().split())
            ces = [
                pack_ce(1 if v == "*" else 0, int(p, 16), int(sc, 16), int(t, 16))
                for v, p, sc, t in re.findall(
                    r"\[([.*])([0-9A-Fa-f]{4})\.([0-9A-Fa-f]{4})\.([0-9A-Fa-f]{4})\]", ces_s
                )
            ]
            if len(cps) == 1:
                if len(ces) == 1:
                    single_map[cps[0]] = ces[0]
                else:
                    multi_map[cps[0]] = ces
            else:
                contractions.append((cps, ces))

    # Build single-CE runs: (cp:21, count_m1:11, ce_packed:31, dp_is_1:1) = 64 bits = 11 chars
    items = sorted(single_map.items())
    single_runs = []
    i = 0
    while i < len(items):
        cp0, ce0 = items[i]
        v0 = (ce0 >> 30) & 1
        p0 = (ce0 >> 14) & 0xFFFF
        s0 = (ce0 >> 5) & 0x1FF
        t0 = ce0 & 0x1F
        j = i + 1
        dp = 1
        if j < len(items):
            cp1, ce1 = items[j]
            v1 = (ce1 >> 30) & 1
            p1 = (ce1 >> 14) & 0xFFFF
            s1 = (ce1 >> 5) & 0x1FF
            t1 = ce1 & 0x1F
            if cp1 == cp0 + 1 and v1 == v0 and s1 == s0 and t1 == t0 and p1 == p0 + 1:
                dp = 1
                while j < len(items) and j - i < 2048:
                    cpk, cek = items[j]
                    if (cpk == cp0 + (j - i)
                        and ((cek >> 30) & 1) == v0
                        and ((cek >> 5) & 0x1FF) == s0
                        and (cek & 0x1F) == t0
                        and ((cek >> 14) & 0xFFFF) == p0 + (j - i)):
                        j += 1
                    else:
                        break
            elif cp1 == cp0 + 1 and v1 == v0 and s1 == s0 and t1 == t0 and p1 == p0:
                dp = 0
                while j < len(items) and j - i < 2048:
                    cpk, cek = items[j]
                    if cpk == cp0 + (j - i) and cek == ce0:
                        j += 1
                    else:
                        break
        cnt_m1 = (j - i) - 1
        packed = (cp0 << 43) | (cnt_m1 << 32) | (ce0 << 1) | dp
        single_runs.append(enc_u(packed, 11))
        i = j

    # Multi-CE table: index (cp:21, off:14, len:5) = 40 bits = 7 chars; pool of 6-char (31-bit) CEs
    multi_idx = []
    multi_pool = []
    for cp in sorted(multi_map):
        ces = multi_map[cp]
        assert len(ces) <= 31
        off = len(multi_pool)
        assert off < (1 << 14)
        multi_idx.append(enc_u((cp << 19) | (off << 5) | len(ces), 7))
        for ce in ces:
            multi_pool.append(enc_u(ce, 6))

    # Contractions sorted by (first_cp, -len(cps), cps) so longest match comes first per starter.
    contractions.sort(key=lambda x: (x[0][0], -len(x[0]), x[0]))
    # Store flat records: (cp0:21, cp1:21, cp2:21 [0 if len 2]) = 11 chars,
    # meta: (off:12, len:3) = 3 chars, ces in contr_pool (6 chars each).
    contr_keys = []
    contr_meta = []
    contr_pool = []
    for cps, ces in contractions:
        assert len(cps) in (2, 3) and len(ces) <= 7
        c0 = cps[0]
        c1 = cps[1]
        c2 = cps[2] if len(cps) == 3 else 0
        contr_keys.append(enc_u((c0 << 42) | (c1 << 21) | c2, 11))
        contr_meta.append(enc_u((len(contr_pool) << 3) | len(ces), 3))
        for ce in ces:
            contr_pool.append(enc_u(ce, 6))

    # Unified_Ideograph ranges from PropList.txt (UTS #10 §10.1.3)
    ui_core: list[tuple[int, int]] = []
    ui_other: list[tuple[int, int]] = []
    for lo, hi, _ in parse_prop_ranges(ucd / "PropList.txt", prop="Unified_Ideograph"):
        if (0x4E00 <= lo and hi <= 0x9FFF) or (0xF900 <= lo and hi <= 0xFAFF):
            ui_core.append((lo, hi))
        else:
            ui_other.append((lo, hi))

    # Per UTS #10 §10.1.3, when multiple @implicitweights ranges share a base (e.g. Tangut
    # FB00 and Tangut Components FB01), `first` is the lowest code point for that base.
    first_by_base: dict[int, int] = {}
    for lo, _hi, base in implicit_ranges:
        if base not in first_by_base or lo < first_by_base[base]:
            first_by_base[base] = lo

    imp_lines_list = [
        f"    if cp >= 0x{lo:x}u32 && cp <= 0x{hi:x}u32 {{ return (0x{base:x}u32, ((cp - 0x{first_by_base[base]:x}u32) | 0x8000u32)) }}"
        for lo, hi, base in implicit_ranges
    ]
    for lo, hi in ui_core:
        imp_lines_list.append(
            f"    if cp >= 0x{lo:x}u32 && cp <= 0x{hi:x}u32 {{ return (0xfb40u32 + (cp >> 15u32), (cp & 0x7fffu32) | 0x8000u32) }}"
        )
    for lo, hi in ui_other:
        imp_lines_list.append(
            f"    if cp >= 0x{lo:x}u32 && cp <= 0x{hi:x}u32 {{ return (0xfb80u32 + (cp >> 15u32), (cp & 0x7fffu32) | 0x8000u32) }}"
        )
    imp_lines = "\n".join(imp_lines_list)

    text = f"""//! Generated Unicode 17.0.0 UCA DUCET tables (allkeys.txt).
//! allkeys.txt sha256: {hashes['allkeys.txt']}
//!
//! Each packed CE `u32` has layout: `(variable:1 << 30) | (primary:16 << 14) | (secondary:9 << 5) | tertiary:5`.

use crate.decode.{{b64_val}}

@no_alloc
fn b64_6_u32(tbl: [u8], off: usize) -> u32 {{
    ((b64_val(tbl[off]) << 30u32) |
        (b64_val(tbl[off + 1usize]) << 24u32) |
        (b64_val(tbl[off + 2usize]) << 18u32) |
        (b64_val(tbl[off + 3usize]) << 12u32) |
        (b64_val(tbl[off + 4usize]) << 6u32) |
        b64_val(tbl[off + 5usize]))
}}

@no_alloc
fn b64_11_u64(tbl: [u8], off: usize) -> u64 {{
    (b64_val(tbl[off]).to_u64() << 60u32) |
        (b64_val(tbl[off + 1usize]).to_u64() << 54u32) |
        (b64_val(tbl[off + 2usize]).to_u64() << 48u32) |
        (b64_val(tbl[off + 3usize]).to_u64() << 42u32) |
        (b64_val(tbl[off + 4usize]).to_u64() << 36u32) |
        (b64_val(tbl[off + 5usize]).to_u64() << 30u32) |
        (b64_val(tbl[off + 6usize]).to_u64() << 24u32) |
        (b64_val(tbl[off + 7usize]).to_u64() << 18u32) |
        (b64_val(tbl[off + 8usize]).to_u64() << 12u32) |
        (b64_val(tbl[off + 9usize]).to_u64() << 6u32) |
        b64_val(tbl[off + 10usize]).to_u64()
}}

@no_alloc
pub fn ducet_implicit_pair(cp: u32) -> (u32, u32) {{
{imp_lines}
    (0xfbc0u32 + (cp >> 15u32), (cp & 0x7fffu32) | 0x8000u32)
}}

/// Looks up single-CE mapping for `cp`. Returns `0` if not in single table (wait: check multi/implicit).
/// Writes the CE into `out[0]` and returns `1` on hit, or `0` on miss.
@no_alloc
pub fn ducet_lookup_single(cp: u32, mut out: [u32]) -> usize {{
    let tbl = "{''.join(single_runs)}".as_bytes()
    let mut lo = 0usize
    let mut hi = {len(single_runs)}usize
    while lo < hi {{
        let mid = lo + (hi - lo) / 2usize
        let w = b64_11_u64(tbl, mid * 11usize)
        let s = ((w >> 43u32) & 0x1fffffu64).to_u32()
        let cnt = ((w >> 32u32) & 0x7ffu64).to_u32()
        if cp < s {{
            hi = mid
        }} else if cp > s + cnt {{
            lo = mid + 1usize
        }} else {{
            let ce0 = ((w >> 1u32) & 0x7fffffffu64).to_u32()
            let dp = (w & 1u64).to_u32()
            if dp == 1u32 && cp > s {{
                let delta = cp - s
                out[0] = ce0 + (delta << 14u32)
            }} else {{
                out[0] = ce0
            }}
            return 1usize
        }}
    }}
    0usize
}}

/// Looks up multi-CE mapping for `cp`. Writes into `out[..n]` and returns `n` (0 on miss).
@no_alloc
pub fn ducet_lookup_multi(cp: u32, mut out: [u32]) -> usize {{
    let idx = "{''.join(multi_idx)}".as_bytes()
    let pool = "{''.join(multi_pool)}".as_bytes()
    let mut lo = 0usize
    let mut hi = {len(multi_idx)}usize
    while lo < hi {{
        let mid = lo + (hi - lo) / 2usize
        let o = mid * 7usize
        let w = (b64_val(idx[o]).to_u64() << 36u32) |
            (b64_val(idx[o + 1usize]).to_u64() << 30u32) |
            (b64_val(idx[o + 2usize]).to_u64() << 24u32) |
            (b64_val(idx[o + 3usize]).to_u64() << 18u32) |
            (b64_val(idx[o + 4usize]).to_u64() << 12u32) |
            (b64_val(idx[o + 5usize]).to_u64() << 6u32) |
            b64_val(idx[o + 6usize]).to_u64()
        let k = ((w >> 19u32) & 0x1fffffu64).to_u32()
        if cp < k {{
            hi = mid
        }} else if cp > k {{
            lo = mid + 1usize
        }} else {{
            let poff = ((w >> 5u32) & 0x3fffu64).to_usize()
            let plen = (w & 0x1fu64).to_usize()
            for i in 0usize..plen {{
                out[i] = b64_6_u32(pool, (poff + i) * 6usize)
            }}
            return plen
        }}
    }}
    0usize
}}

/// Returns the total number of DUCET contractions.
@no_alloc
pub fn ducet_contraction_count() -> usize {{
    {len(contractions)}usize
}}

/// Finds the first contraction index starting with `c0`, or `ducet_contraction_count()`.
@no_alloc
pub fn ducet_contraction_first(c0: u32) -> usize {{
    let keys = "{''.join(contr_keys)}".as_bytes()
    let mut lo = 0usize
    let mut hi = {len(contractions)}usize
    while lo < hi {{
        let mid = lo + (hi - lo) / 2usize
        let k0 = ((b64_11_u64(keys, mid * 11usize) >> 42u32) & 0x1fffffu64).to_u32()
        if k0 < c0 {{
            lo = mid + 1usize
        }} else {{
            hi = mid
        }}
    }}
    lo
}}

/// Reads contraction key `(c0, c1, c2)` (`c2 == 0` for 2-scalar contractions).
@no_alloc
pub fn ducet_contraction_key(idx: usize) -> (u32, u32, u32) {{
    let keys = "{''.join(contr_keys)}".as_bytes()
    let w = b64_11_u64(keys, idx * 11usize)
    (((w >> 42u32) & 0x1fffffu64).to_u32(), ((w >> 21u32) & 0x1fffffu64).to_u32(), (w & 0x1fffffu64).to_u32())
}}

/// Writes CEs for contraction `idx` into `out` and returns count.
@no_alloc
pub fn ducet_contraction_ces(idx: usize, mut out: [u32]) -> usize {{
    let meta = "{''.join(contr_meta)}".as_bytes()
    let pool = "{''.join(contr_pool)}".as_bytes()
    let mo = idx * 3usize
    let mw = (b64_val(meta[mo]) << 12u32) | (b64_val(meta[mo + 1usize]) << 6u32) | b64_val(meta[mo + 2usize])
    let poff = (mw >> 3u32).to_usize()
    let plen = (mw & 7u32).to_usize()
    for i in 0usize..plen {{
        out[i] = b64_6_u32(pool, (poff + i) * 6usize)
    }}
    plen
}}
"""
    (out_dir / "data_ducet.slime").write_text(text)


def write_data_props(ucd: Path, out_dir: Path, gc_by_cp, hashes: dict[str, str]):
    # General_Category major classes for regex \p{...}: L, Lu, Ll, Lt, Lm, Lo, M, N, Nd, P, S, Z, C
    # plus White_Space from PropList, and exact UAX #44 Table 12 complement for C (incl. Cn).
    cats = {}
    for name in ("L", "Lu", "Ll", "Lt", "Lm", "Lo", "M", "N", "Nd", "P", "S", "Z"):
        if len(name) == 1:
            cats[name] = {cp for cp, gc in gc_by_cp.items() if gc.startswith(name)}
        else:
            cats[name] = {cp for cp, gc in gc_by_cp.items() if gc == name}
    non_c = cats["L"] | cats["M"] | cats["N"] | cats["P"] | cats["S"] | cats["Z"]
    c_expected = {cp for cp in range(0x110000) if cp not in non_c}
    assert all(gc_by_cp.get(cp, "Cn").startswith("C") for cp in c_expected)
    assert all(not gc.startswith("C") for cp, gc in gc_by_cp.items() if cp in non_c)
    ws: set[int] = set()
    for lo, hi, _ in parse_prop_ranges(ucd / "PropList.txt", prop="White_Space"):
        ws.update(range(lo, hi + 1))
    cats["WS"] = ws

    # Simple case folding (CaseFolding.txt C + S) equivalence table for exact O(log N) (?i) regex matching.
    fold_c: dict[int, int] = {}
    fold_s: dict[int, int] = {}
    with (ucd / "CaseFolding.txt").open() as f:
        for line in f:
            s = line.split("#", 1)[0].strip()
            if not s:
                continue
            p = [x.strip() for x in s.split(";")]
            cp = int(p[0], 16)
            status = p[1]
            seq = [int(x, 16) for x in p[2].split()]
            if status == "C":
                assert len(seq) == 1
                fold_c[cp] = seq[0]
            elif status == "S":
                assert len(seq) == 1
                fold_s[cp] = seq[0]
    fold_cs = {**fold_c, **fold_s}
    groups: dict[int, list[int]] = {}
    for cp in range(0x110000):
        if 0xD800 <= cp <= 0xDFFF:
            continue
        fc = fold_cs.get(cp, cp)
        groups.setdefault(fc, []).append(cp)
    fold_pairs: list[tuple[int, int]] = []
    for fc, ms in sorted(groups.items()):
        if len(ms) <= 1:
            continue
        for m in sorted(ms):
            if m != fc:
                fold_pairs.append((fc, m))
    fold_b64 = "".join(enc_u((fc << 21) | m, 7) for fc, m in fold_pairs)
    fold_s_arms = "\n".join(f"        0x{cp:04x}u32 => 0x{tgt:04x}u32," for cp, tgt in sorted(fold_s.items()))

    fns = []
    for name, cps in cats.items():
        b64, n = encode_bool_ranges(cps)
        fns.append(
            f'@no_alloc\npub fn is_gc_{name.lower()}(cp: u32) -> bool {{\n    has_range5("{b64}".as_bytes(), {n}usize, cp)\n}}'
        )
    text = f"""//! Generated Unicode 17.0.0 General_Category, White_Space, and simple case-fold tables for regex.
//! UnicodeData.txt sha256: {hashes['UnicodeData.txt']}
//! PropList.txt sha256: {hashes['PropList.txt']}
//! CaseFolding.txt sha256: {hashes['CaseFolding.txt']}

use crate.decode.{{b64_val, has_range5}}

{chr(10).join(fns)}

/// UAX #44 Table 12 `Other` (`C`) = `Cc | Cf | Cs | Co | Cn`.
@no_alloc
pub fn is_gc_c(cp: u32) -> bool {{
    cp <= 0x10ffffu32 && !(is_gc_l(cp) || is_gc_m(cp) || is_gc_n(cp) || is_gc_p(cp) || is_gc_s(cp) || is_gc_z(cp))
}}

/// Returns the `CaseFolding.txt` status `S` override for `cp`, or `0` if none.
@no_alloc
pub fn simple_fold_s(cp: u32) -> u32 {{
    match cp {{
{fold_s_arms}
        _ => 0u32,
    }}
}}

@no_alloc
fn fold_pair_at(tbl: [u8], idx: usize) -> (u32, u32) {{
    let o = idx * 7usize
    let w = (b64_val(tbl[o]).to_u64() << 36u32) |
        (b64_val(tbl[o + 1usize]).to_u64() << 30u32) |
        (b64_val(tbl[o + 2usize]).to_u64() << 24u32) |
        (b64_val(tbl[o + 3usize]).to_u64() << 18u32) |
        (b64_val(tbl[o + 4usize]).to_u64() << 12u32) |
        (b64_val(tbl[o + 5usize]).to_u64() << 6u32) |
        b64_val(tbl[o + 6usize]).to_u64()
    (((w >> 21u32) & 0x1fffffu64).to_u32(), (w & 0x1fffffu64).to_u32())
}}

@no_alloc
fn fold_pair_find(tbl: [u8], n: usize, fc: u32) -> (bool, usize) {{
    let mut lo = 0usize
    let mut hi = n
    while lo < hi {{
        let mid = lo + (hi - lo) / 2usize
        let (k, _) = fold_pair_at(tbl, mid)
        if fc < k {{
            hi = mid
        }} else if fc > k {{
            lo = mid + 1usize
        }} else {{
            let mut s = mid
            while s > 0usize {{
                let (pk, _) = fold_pair_at(tbl, s - 1usize)
                if pk != fc {{ break }}
                s -= 1usize
            }}
            return (true, s)
        }}
    }}
    (false, 0usize)
}}

@no_alloc
fn fold_pairs_bytes() -> [u8] {{
    "{fold_b64}".as_bytes()
}}

/// Returns true if any scalar sharing simple case-fold `fc` lies in `[lo..=hi]`.
@no_alloc
pub fn fold_equiv_hits_range(fc: u32, lo: u32, hi: u32) -> bool {{
    if fc >= lo && fc <= hi {{ return true }}
    let tbl = fold_pairs_bytes()
    let n = {len(fold_pairs)}usize
    let (ok, mut idx) = fold_pair_find(tbl, n, fc)
    if !ok {{ return false }}
    while idx < n {{
        let (k, other) = fold_pair_at(tbl, idx)
        if k != fc {{ break }}
        if other >= lo && other <= hi {{ return true }}
        idx += 1usize
    }}
    false
}}

/// Returns true if any scalar sharing simple case-fold `fc` has GC `kind` (`6=Lu, 7=Ll, 8=Lt`).
@no_alloc
pub fn fold_equiv_matches_cased_gc(fc: u32, kind: u8) -> bool {{
    if (kind == 6u8 && is_gc_lu(fc)) || (kind == 7u8 && is_gc_ll(fc)) || (kind == 8u8 && is_gc_lt(fc)) {{
        return true
    }}
    let tbl = fold_pairs_bytes()
    let n = {len(fold_pairs)}usize
    let (ok, mut idx) = fold_pair_find(tbl, n, fc)
    if !ok {{ return false }}
    while idx < n {{
        let (k, other) = fold_pair_at(tbl, idx)
        if k != fc {{ break }}
        if (kind == 6u8 && is_gc_lu(other)) || (kind == 7u8 && is_gc_ll(other)) || (kind == 8u8 && is_gc_lt(other)) {{
            return true
        }}
        idx += 1usize
    }}
    false
}}
"""
    (out_dir / "data_props.slime").write_text(text)


def update_utf8_slime(utf8_path: Path, ucd: Path):
    src = utf8_path.read_text()
    snippet = build_utf8_snippet(ucd)
    start_marker = "// BEGIN GENERATED UAX29_17"
    end_marker = "// END GENERATED UAX29_17"
    if start_marker in src and end_marker in src:
        pre = src.split(start_marker, 1)[0]
        post = src.split(end_marker, 1)[1]
        utf8_path.write_text(pre + snippet + post)
    else:
        raise SystemExit(f"Markers {start_marker!r} / {end_marker!r} not found in {utf8_path}")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--ucd-dir", required=True, type=Path)
    ap.add_argument("--out-dir", type=Path, default=Path(__file__).resolve().parent / "src")
    ap.add_argument("--update-utf8", action="store_true")
    ap.add_argument("--utf8-path", type=Path, default=Path(__file__).resolve().parent.parent / "utf8.slime")
    args = ap.parse_args()

    ucd = args.ucd_dir
    hashes = {}
    for fn in REQUIRED_FILES:
        p = ucd / fn
        if not p.is_file():
            raise SystemExit(f"Missing required Unicode 17.0.0 file: {p}")
        hashes[fn] = sha256_file(p)

    args.out_dir.mkdir(parents=True, exist_ok=True)
    gc_by_cp, ccc_by_cp, canon_decomp, compat_decomp, simple_upper, simple_lower, simple_title = parse_unicode_data(
        ucd / "UnicodeData.txt"
    )
    write_data_case(ucd, args.out_dir, gc_by_cp, simple_upper, simple_lower, simple_title, hashes)
    write_data_norm(ucd, args.out_dir, ccc_by_cp, canon_decomp, compat_decomp, hashes)
    write_data_width(ucd, args.out_dir, gc_by_cp, hashes)
    write_data_linebreak(ucd, args.out_dir, gc_by_cp, hashes)
    write_data_ducet(ucd, args.out_dir, hashes)
    write_data_props(ucd, args.out_dir, gc_by_cp, hashes)
    if args.update_utf8:
        update_utf8_slime(args.utf8_path, ucd)

    for fn in sorted(args.out_dir.glob("data_*.slime")):
        print(f"wrote {fn.name}: {fn.stat().st_size:,} bytes")
    if args.update_utf8:
        print(f"updated {args.utf8_path}: {args.utf8_path.stat().st_size:,} bytes")


if __name__ == "__main__":
    main()
