#!/usr/bin/env python3
"""TDD verification for D09 OpenType shaping (GSUB/GPOS ctx formats 1 & 2,
GDEF MarkGlyphSetsDef / UseMarkFilteringSet, MarkAttachClassDef, IgnoreBase/Lig)
and UAX #9 Unicode Bidirectional Algorithm against HarfBuzz (`hb-shape`).
"""

from __future__ import annotations

import json
import os
import struct
import subprocess
import sys
import tempfile
import unicodedata
from pathlib import Path


def run_cli(cli: Path, cwd: Path, args: list[str]) -> subprocess.CompletedProcess[bytes]:
    env = dict(os.environ)
    env["SLIME_GRANT_FS_ROOT"] = str(cwd)
    return subprocess.run(
        [str(cli), *args],
        cwd=str(cwd),
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        timeout=30,
    )


def hb_shape(
    font: Path,
    text: str,
    direction: str | None = None,
    script: str | None = None,
    features: str | None = None,
) -> list[tuple[int, int, int, int, int]]:
    cmd = ["hb-shape", "--shapers=ot", "--no-glyph-names", "--utf8-clusters", "--output-format=json"]
    if direction:
        cmd.append(f"--direction={direction}")
    if script:
        cmd.append(f"--script={script}")
    if features:
        cmd.append(f"--features={features}")
    cmd.extend([str(font), text])
    out = subprocess.check_output(cmd, timeout=15)
    return [(g["g"], g["ax"], g["cl"], g["dx"], g["dy"]) for g in json.loads(out)]


def parse_layout(stdout: bytes) -> list[tuple[int, int, int, int, int]]:
    parts = stdout.decode().strip().split()
    assert len(parts) >= 2 and parts[0] == "OK" and parts[1].startswith("count="), stdout
    count = int(parts[1].split("=")[1])
    rows = [tuple(map(int, tok.split(":"))) for tok in parts[2:]]
    assert len(rows) == count, (count, rows)
    return rows  # type: ignore[return-value]


def make_sfnt(tables: list[tuple[bytes, bytes]], sig: bytes = b"\x00\x01\x00\x00") -> bytes:
    tables = sorted(tables, key=lambda t: t[0])
    out = bytearray(sig + struct.pack(">HHHH", len(tables), 128, 3, 0))
    off = 12 + len(tables) * 16
    bodies = bytearray()
    for tag, body in tables:
        out += tag + struct.pack(">III", 0, off, len(body))
        pad = (4 - (len(body) % 4)) % 4
        bodies += body + b"\x00" * pad
        off += len(body) + pad
    return bytes(out + bodies)


def make_cov1(gids: list[int]) -> bytes:
    gids = sorted(set(gids))
    return struct.pack(">HH", 1, len(gids)) + b"".join(struct.pack(">H", g) for g in gids)


def make_classdef1(start: int, classes: list[int]) -> bytes:
    return struct.pack(">HHH", 1, start, len(classes)) + b"".join(struct.pack(">H", c) for c in classes)


def make_classdef2(ranges: list[tuple[int, int, int]]) -> bytes:
    ranges = sorted(ranges, key=lambda r: r[0])
    return struct.pack(">HH", 2, len(ranges)) + b"".join(struct.pack(">HHH", s, e, c) for s, e, c in ranges)


def make_gdef(
    glyph_class: bytes = b"",
    mark_attach: bytes = b"",
    mark_sets: list[bytes] | None = None,
) -> bytes:
    minor = 2 if mark_sets is not None else 0
    hdr_len = 14 if minor >= 2 else 12
    body = bytearray()
    gcd_off = 0
    if glyph_class:
        gcd_off = hdr_len + len(body)
        body += glyph_class
    mac_off = 0
    if mark_attach:
        mac_off = hdr_len + len(body)
        body += mark_attach
    mgs_off = 0
    if mark_sets is not None:
        mgs_off = hdr_len + len(body)
        mgs_hdr_len = 4 + 4 * len(mark_sets)
        mgs_body = bytearray()
        offs = []
        for cov in mark_sets:
            offs.append(mgs_hdr_len + len(mgs_body))
            mgs_body += cov
        body += struct.pack(">HH", 1, len(mark_sets)) + b"".join(struct.pack(">I", o) for o in offs) + mgs_body
    hdr = struct.pack(">HHHHHH", 1, minor, gcd_off, 0, 0, mac_off)
    if minor >= 2:
        hdr += struct.pack(">H", mgs_off)
    return hdr + bytes(body)


def make_lookup(ltype: int, flag: int, subtables: list[bytes], mark_filtering_set: int | None = None) -> bytes:
    hdr_len = 6 + 2 * len(subtables) + (2 if (flag & 0x0010) else 0)
    body = bytearray()
    offs = []
    for st in subtables:
        offs.append(hdr_len + len(body))
        body += st
    hdr = struct.pack(">HHH", ltype, flag, len(subtables)) + b"".join(struct.pack(">H", o) for o in offs)
    if flag & 0x0010:
        hdr += struct.pack(">H", 0 if mark_filtering_set is None else mark_filtering_set)
    return hdr + bytes(body)


def make_ot_table(
    script_tag: bytes,
    features: list[tuple[bytes, list[int]]],
    lookups: list[bytes],
) -> bytes:
    lang = struct.pack(">HHH", 0, 0xFFFF, len(features)) + b"".join(struct.pack(">H", i) for i in range(len(features)))
    sc = struct.pack(">HH", 4, 0) + lang
    sl = struct.pack(">H", 1) + script_tag + struct.pack(">H", 8) + sc

    f_hdr = 2 + 6 * len(features)
    f_body = bytearray()
    f_recs = bytearray()
    for tag, lidxs in features:
        f_recs += tag + struct.pack(">H", f_hdr + len(f_body))
        f_body += struct.pack(">HH", 0, len(lidxs)) + b"".join(struct.pack(">H", x) for x in lidxs)
    fl = struct.pack(">H", len(features)) + bytes(f_recs) + bytes(f_body)

    l_hdr = 2 + 2 * len(lookups)
    l_body = bytearray()
    l_offs = []
    for lk in lookups:
        l_offs.append(l_hdr + len(l_body))
        l_body += lk
    ll = struct.pack(">H", len(lookups)) + b"".join(struct.pack(">H", o) for o in l_offs) + bytes(l_body)

    s_off = 10
    f_off = s_off + len(sl)
    l_off = f_off + len(fl)
    return struct.pack(">IHHH", 0x00010000, s_off, f_off, l_off) + sl + fl + ll


def make_cmap4(mapping: dict[int, int]) -> bytes:
    items = sorted(mapping.items())
    end_c = []
    start_c = []
    deltas = []
    rng_o = []
    for cp, gid in items:
        start_c.append(cp)
        end_c.append(cp)
        deltas.append((gid - cp) & 0xFFFF)
        rng_o.append(0)
    start_c.append(0xFFFF)
    end_c.append(0xFFFF)
    deltas.append(1)
    rng_o.append(0)
    sc = len(end_c)
    sc2 = sc * 2
    sub = (
        struct.pack(">HHHHHHH", 4, 16 + sc * 8, 0, sc2, 0, 0, 0)
        + b"".join(struct.pack(">H", x) for x in end_c)
        + b"\x00\x00"
        + b"".join(struct.pack(">H", x) for x in start_c)
        + b"".join(struct.pack(">H", x) for x in deltas)
        + b"".join(struct.pack(">H", x) for x in rng_o)
    )
    return struct.pack(">HH", 0, 1) + struct.pack(">HHI", 3, 1, 12) + sub


def make_base_font(
    mapping: dict[int, int],
    advances: dict[int, int] | None = None,
    num_glyphs: int = 64,
    gsub: bytes | None = None,
    gpos: bytes | None = None,
    gdef: bytes | None = None,
) -> bytes:
    head = bytearray(54)
    struct.pack_into(">I", head, 0, 0x00010000)
    struct.pack_into(">I", head, 12, 0x5F0F3CF5)
    struct.pack_into(">H", head, 18, 1000)
    maxp = struct.pack(">IH", 0x00005000, num_glyphs)
    hhea = bytearray(36)
    struct.pack_into(">I", hhea, 0, 0x00010000)
    struct.pack_into(">hhh", hhea, 4, 800, -200, 0)
    struct.pack_into(">H", hhea, 34, num_glyphs)
    hmtx = bytearray()
    for g in range(num_glyphs):
        adv = 500 if advances is None else advances.get(g, 500)
        hmtx += struct.pack(">Hh", adv, 0)
    tables = [
        (b"cmap", make_cmap4(mapping)),
        (b"head", bytes(head)),
        (b"hhea", bytes(hhea)),
        (b"hmtx", bytes(hmtx)),
        (b"maxp", maxp),
    ]
    if gsub is not None:
        tables.append((b"GSUB", gsub))
    if gpos is not None:
        tables.append((b"GPOS", gpos))
    if gdef is not None:
        tables.append((b"GDEF", gdef))
    return make_sfnt(tables)


def sub_single2(pairs: dict[int, int]) -> bytes:
    items = sorted(pairs.items())
    cov = make_cov1([k for k, _ in items])
    hdr_len = 6 + 2 * len(items)
    return (
        struct.pack(">HHH", 2, hdr_len, len(items))
        + b"".join(struct.pack(">H", v) for _, v in items)
        + cov
    )


def sub_liga(first: int, comps: list[int], repl: int) -> bytes:
    cov = make_cov1([first])
    lig = struct.pack(">HH", repl, 1 + len(comps)) + b"".join(struct.pack(">H", c) for c in comps)
    ligset = struct.pack(">HH", 1, 4) + lig
    return struct.pack(">HHHH", 1, 8, 1, 8 + len(cov)) + cov + ligset


def sub_ctx_fmt1(rules_by_first: dict[int, list[tuple[list[int], list[tuple[int, int]]]]]) -> bytes:
    firsts = sorted(rules_by_first.keys())
    cov = make_cov1(firsts)
    hdr_len = 6 + 2 * len(firsts)
    body = bytearray()
    rs_offs = []
    for fg in firsts:
        rules = rules_by_first[fg]
        if not rules:
            rs_offs.append(0)
            continue
        rs_offs.append(hdr_len + len(body))
        r_hdr_len = 2 + 2 * len(rules)
        r_body = bytearray()
        r_offs = []
        for inp_tail, recs in rules:
            r_offs.append(r_hdr_len + len(r_body))
            r_body += (
                struct.pack(">HH", 1 + len(inp_tail), len(recs))
                + b"".join(struct.pack(">H", g) for g in inp_tail)
                + b"".join(struct.pack(">HH", s, l) for s, l in recs)
            )
        body += struct.pack(">H", len(rules)) + b"".join(struct.pack(">H", o) for o in r_offs) + r_body
    cov_off = hdr_len + len(body)
    return struct.pack(">HHH", 1, cov_off, len(firsts)) + b"".join(struct.pack(">H", o) for o in rs_offs) + body + cov


def sub_ctx_fmt2(
    cov_gids: list[int],
    cls_def: bytes,
    num_classes: int,
    rules_by_cls: dict[int, list[tuple[list[int], list[tuple[int, int]]]]],
) -> bytes:
    cov = make_cov1(cov_gids)
    hdr_len = 8 + 2 * num_classes
    body = bytearray()
    cs_offs = []
    for c in range(num_classes):
        rules = rules_by_cls.get(c)
        if not rules:
            cs_offs.append(0)
            continue
        cs_offs.append(hdr_len + len(body))
        r_hdr_len = 2 + 2 * len(rules)
        r_body = bytearray()
        r_offs = []
        for inp_tail, recs in rules:
            r_offs.append(r_hdr_len + len(r_body))
            r_body += (
                struct.pack(">HH", 1 + len(inp_tail), len(recs))
                + b"".join(struct.pack(">H", x) for x in inp_tail)
                + b"".join(struct.pack(">HH", s, l) for s, l in recs)
            )
        body += struct.pack(">H", len(rules)) + b"".join(struct.pack(">H", o) for o in r_offs) + r_body
    cov_off = hdr_len + len(body)
    cls_off = cov_off + len(cov)
    return (
        struct.pack(">HHHH", 2, cov_off, cls_off, num_classes)
        + b"".join(struct.pack(">H", o) for o in cs_offs)
        + body
        + cov
        + cls_def
    )


def sub_chain_fmt1(
    rules_by_first: dict[int, list[tuple[list[int], list[int], list[int], list[tuple[int, int]]]]],
) -> bytes:
    firsts = sorted(rules_by_first.keys())
    cov = make_cov1(firsts)
    hdr_len = 6 + 2 * len(firsts)
    body = bytearray()
    rs_offs = []
    for fg in firsts:
        rules = rules_by_first[fg]
        if not rules:
            rs_offs.append(0)
            continue
        rs_offs.append(hdr_len + len(body))
        r_hdr_len = 2 + 2 * len(rules)
        r_body = bytearray()
        r_offs = []
        for back, inp_tail, look, recs in rules:
            r_offs.append(r_hdr_len + len(r_body))
            r_body += (
                struct.pack(">H", len(back))
                + b"".join(struct.pack(">H", g) for g in back)
                + struct.pack(">H", 1 + len(inp_tail))
                + b"".join(struct.pack(">H", g) for g in inp_tail)
                + struct.pack(">H", len(look))
                + b"".join(struct.pack(">H", g) for g in look)
                + struct.pack(">H", len(recs))
                + b"".join(struct.pack(">HH", s, l) for s, l in recs)
            )
        body += struct.pack(">H", len(rules)) + b"".join(struct.pack(">H", o) for o in r_offs) + r_body
    cov_off = hdr_len + len(body)
    return struct.pack(">HHH", 1, cov_off, len(firsts)) + b"".join(struct.pack(">H", o) for o in rs_offs) + body + cov


def sub_chain_fmt2(
    cov_gids: list[int],
    back_cls: bytes,
    inp_cls: bytes,
    look_cls: bytes,
    num_classes: int,
    rules_by_cls: dict[int, list[tuple[list[int], list[int], list[int], list[tuple[int, int]]]]],
) -> bytes:
    cov = make_cov1(cov_gids)
    hdr_len = 12 + 2 * num_classes
    body = bytearray()
    cs_offs = []
    for c in range(num_classes):
        rules = rules_by_cls.get(c)
        if not rules:
            cs_offs.append(0)
            continue
        cs_offs.append(hdr_len + len(body))
        r_hdr_len = 2 + 2 * len(rules)
        r_body = bytearray()
        r_offs = []
        for back, inp_tail, look, recs in rules:
            r_offs.append(r_hdr_len + len(r_body))
            r_body += (
                struct.pack(">H", len(back))
                + b"".join(struct.pack(">H", x) for x in back)
                + struct.pack(">H", 1 + len(inp_tail))
                + b"".join(struct.pack(">H", x) for x in inp_tail)
                + struct.pack(">H", len(look))
                + b"".join(struct.pack(">H", x) for x in look)
                + struct.pack(">H", len(recs))
                + b"".join(struct.pack(">HH", s, l) for s, l in recs)
            )
        body += struct.pack(">H", len(rules)) + b"".join(struct.pack(">H", o) for o in r_offs) + r_body
    cov_off = hdr_len + len(body)
    body += cov
    b_off = 0
    if back_cls:
        b_off = hdr_len + len(body)
        body += back_cls
    i_off = hdr_len + len(body)
    body += inp_cls
    l_off = 0
    if look_cls:
        l_off = hdr_len + len(body)
        body += look_cls
    return (
        struct.pack(">HHHHHH", 2, cov_off, b_off, i_off, l_off, num_classes)
        + b"".join(struct.pack(">H", o) for o in cs_offs)
        + body
    )


def sub_single_pos_fmt1(gids: list[int], x_place: int = 0, y_place: int = 0, x_adv: int = 0) -> bytes:
    fmt = 0
    vals = []
    if x_place:
        fmt |= 1
        vals.append(x_place)
    if y_place:
        fmt |= 2
        vals.append(y_place)
    if x_adv:
        fmt |= 4
        vals.append(x_adv)
    cov_off = 6 + 2 * len(vals)
    return struct.pack(">HHH", 1, cov_off, fmt) + b"".join(struct.pack(">h", v) for v in vals) + make_cov1(gids)


def compare_exact(cli: Path, tmp: Path, name: str, font_bytes: bytes, text: str, direction: str | None = None, script: str | None = None) -> None:
    fp = tmp / f"{name}.ttf"
    fp.write_bytes(font_bytes)
    want = hb_shape(fp, text, direction=direction, script=script)
    res = run_cli(cli, tmp, ["font-layout", fp.name, text])
    assert res.returncode == 0, f"{name} rc={res.returncode} err={res.stderr.decode()}"
    got = parse_layout(res.stdout)
    assert got == want, f"{name} text={text!r}:\n  got ={got}\n  want={want}"


# ==============================================================================
# Independent Python UAX #9 reference implementation for mixed-bidi paragraphs
# ==============================================================================

BIDI_BRACKETS = {
    0x0028: (1, 0x0029), 0x0029: (2, 0x0028),
    0x005B: (1, 0x005D), 0x005D: (2, 0x005B),
    0x007B: (1, 0x007D), 0x007D: (2, 0x007B),
}
BIDI_MIRROR = {0x0028: 0x0029, 0x0029: 0x0028, 0x005B: 0x005D, 0x005D: 0x005B, 0x007B: 0x007D, 0x007D: 0x007B}


def ref_bidi_levels(text: str) -> tuple[int, list[int]]:
    """Minimal independent UAX #9 reference for paragraph test verification."""
    cps = [ord(c) for c in text]
    n = len(cps)
    cls = [unicodedata.bidirectional(c) for c in text]

    def match_iso(start: int) -> int:
        depth = 1
        for k in range(start + 1, n):
            if cls[k] in ("LRI", "RLI", "FSI"):
                depth += 1
            elif cls[k] == "PDI":
                depth -= 1
                if depth == 0:
                    return k
        return n

    def p2_p3(start: int, end: int) -> int:
        k = start
        while k < end:
            c = cls[k]
            if c in ("LRI", "RLI", "FSI"):
                k = match_iso(k) + 1
                continue
            if c in ("R", "AL"):
                return 1
            if c == "L":
                return 0
            k += 1
        return 0

    para = p2_p3(0, n)
    levels = [para] * n
    stack = [(para, None, False)]
    oi = 0
    oe = 0
    vi = 0
    iso_pair: dict[int, int] = {}
    iso_open: dict[int, int] = {}
    for i, c in enumerate(cls):
        if c in ("RLE", "LRE", "RLO", "LRO"):
            cur = stack[-1][0]
            nxt = (cur + 1) | 1 if c in ("RLE", "RLO") else (cur + 2) & ~1
            if nxt <= 125 and oi == 0 and oe == 0:
                ov = "R" if c == "RLO" else ("L" if c == "LRO" else None)
                stack.append((nxt, ov, False))
            elif oi == 0:
                oe += 1
        elif c in ("RLI", "LRI", "FSI"):
            d = c
            if c == "FSI":
                d = "RLI" if p2_p3(i + 1, match_iso(i)) == 1 else "LRI"
            cur, ov, _ = stack[-1]
            levels[i] = cur
            if ov is not None:
                cls[i] = ov
            nxt = (cur + 1) | 1 if d == "RLI" else (cur + 2) & ~1
            if nxt <= 125 and oi == 0 and oe == 0:
                vi += 1
                stack.append((nxt, None, True))
                iso_pair[i] = match_iso(i)
                if iso_pair[i] < n:
                    iso_open[iso_pair[i]] = i
            else:
                oi += 1
        elif c == "PDI":
            if oi > 0:
                oi -= 1
            elif vi > 0:
                oe = 0
                while not stack[-1][2]:
                    stack.pop()
                stack.pop()
                vi -= 1
            cur, ov, _ = stack[-1]
            levels[i] = cur
            if ov is not None:
                cls[i] = ov
        elif c == "PDF":
            if oi == 0:
                if oe > 0:
                    oe -= 1
                elif not stack[-1][2] and len(stack) > 1:
                    stack.pop()
        elif c == "B":
            levels[i] = para
        else:
            cur, ov, _ = stack[-1]
            levels[i] = cur
            if ov is not None and c not in ("BN",):
                cls[i] = ov

    removed = {"RLE", "LRE", "RLO", "LRO", "PDF", "BN"}
    kept = [i for i in range(n) if cls[i] not in removed]
    # Build level runs and chain into isolating run sequences.
    runs: list[list[int]] = []
    for idx in kept:
        if not runs or levels[idx] != levels[runs[-1][-1]] or cls[runs[-1][-1]] == "B":
            runs.append([idx])
        else:
            runs[-1].append(idx)
    run_of_start = {r[0]: ri for ri, r in enumerate(runs)}
    run_of_end = {r[-1]: ri for ri, r in enumerate(runs)}
    next_run: dict[int, int] = {}
    has_prev: set[int] = set()
    for ri, r in enumerate(runs):
        last = r[-1]
        if last in iso_pair and iso_pair[last] < n:
            pdi = iso_pair[last]
            if pdi in run_of_start:
                nr = run_of_start[pdi]
                if levels[pdi] == levels[last]:
                    next_run[ri] = nr
                    has_prev.add(nr)
    for ri in range(len(runs)):
        if ri in has_prev:
            continue
        seq = []
        cur_r: int | None = ri
        while cur_r is not None:
            seq.extend(runs[cur_r])
            cur_r = next_run.get(cur_r)
        lv = levels[seq[0]]
        first_i, last_i = seq[0], seq[-1]
        prev_lv = para
        for k in range(first_i - 1, -1, -1):
            if cls[k] not in removed:
                prev_lv = levels[k]
                break
        next_lv = para
        if cls[last_i] not in ("B",):
            for k in range(last_i + 1, n):
                if cls[k] not in removed:
                    next_lv = levels[k]
                    break
        sos = "R" if max(prev_lv, lv) & 1 else "L"
        eos = "R" if max(lv, next_lv) & 1 else "L"
        emb = "R" if lv & 1 else "L"
        opp = "L" if emb == "R" else "R"

        # W1
        prev = sos
        for idx in seq:
            if cls[idx] == "NSM":
                cls[idx] = "ON" if prev in ("LRI", "RLI", "FSI", "PDI") else prev
            else:
                prev = cls[idx]
        # W2
        last_strong = sos
        for idx in seq:
            if cls[idx] in ("L", "R", "AL"):
                last_strong = cls[idx]
            elif cls[idx] == "EN" and last_strong == "AL":
                cls[idx] = "AN"
        # W3
        for idx in seq:
            if cls[idx] == "AL":
                cls[idx] = "R"
        # W4
        for p in range(1, len(seq) - 1):
            c = cls[seq[p]]
            a, b = cls[seq[p - 1]], cls[seq[p + 1]]
            if c == "ES" and a == "EN" and b == "EN":
                cls[seq[p]] = "EN"
            elif c == "CS" and a == "EN" and b == "EN":
                cls[seq[p]] = "EN"
            elif c == "CS" and a == "AN" and b == "AN":
                cls[seq[p]] = "AN"
        # W5
        p = 0
        while p < len(seq):
            if cls[seq[p]] == "ET":
                q = p
                while q < len(seq) and cls[seq[q]] == "ET":
                    q += 1
                before = p > 0 and cls[seq[p - 1]] == "EN"
                after = q < len(seq) and cls[seq[q]] == "EN"
                if before or after:
                    for k in range(p, q):
                        cls[seq[k]] = "EN"
                p = q
            else:
                p += 1
        # W6
        for idx in seq:
            if cls[idx] in ("ES", "ET", "CS"):
                cls[idx] = "ON"
        # W7
        last_strong = sos
        for idx in seq:
            if cls[idx] in ("L", "R"):
                last_strong = cls[idx]
            elif cls[idx] == "EN" and last_strong == "L":
                cls[idx] = "L"
        # N0 (BD16)
        bstack: list[tuple[int, int]] = []
        pairs: list[tuple[int, int]] = []
        for p, idx in enumerate(seq):
            if cls[idx] == "ON" and cps[idx] in BIDI_BRACKETS:
                kind, peer = BIDI_BRACKETS[cps[idx]]
                if kind == 1:
                    if len(bstack) >= 63:
                        break
                    bstack.append((p, peer))
                else:
                    for sp in range(len(bstack) - 1, -1, -1):
                        if bstack[sp][1] == cps[idx]:
                            pairs.append((bstack[sp][0], p))
                            del bstack[sp:]
                            break
        pairs.sort()
        for op_p, cl_p in pairs:
            found_e = False
            found_o = False
            for k in range(op_p + 1, cl_p):
                ck = cls[seq[k]]
                sc = "L" if ck == "L" else ("R" if ck in ("R", "EN", "AN") else None)
                if sc == emb:
                    found_e = True
                    break
                if sc == opp:
                    found_o = True
            res_d = None
            if found_e:
                res_d = emb
            elif found_o:
                ctx = sos
                for k in range(op_p - 1, -1, -1):
                    ck = cls[seq[k]]
                    if ck == "L":
                        ctx = "L"
                        break
                    if ck in ("R", "EN", "AN"):
                        ctx = "R"
                        break
                res_d = opp if ctx == opp else emb
            if res_d is not None:
                cls[seq[op_p]] = res_d
                cls[seq[cl_p]] = res_d
        # N1-N2
        neutrals = {"B", "S", "WS", "ON", "LRI", "RLI", "FSI", "PDI"}
        def eff_s(x: str) -> str:
            return "R" if x in ("R", "EN", "AN") else ("L" if x == "L" else "")
        p = 0
        while p < len(seq):
            if cls[seq[p]] in neutrals:
                q = p
                while q < len(seq) and cls[seq[q]] in neutrals:
                    q += 1
                bl = eff_s(cls[seq[p - 1]]) if p > 0 else sos
                al = eff_s(cls[seq[q]]) if q < len(seq) else eos
                fill = bl if (bl and bl == al) else emb
                for k in range(p, q):
                    cls[seq[k]] = fill
                p = q
            else:
                p += 1
        # I1-I2
        for idx in seq:
            c = cls[idx]
            if (lv & 1) == 0:
                if c == "R":
                    levels[idx] += 1
                elif c in ("AN", "EN"):
                    levels[idx] += 2
            else:
                if c in ("L", "EN", "AN"):
                    levels[idx] += 1

    # L1
    orig = [unicodedata.bidirectional(c) for c in text]
    for i in range(n):
        if orig[i] in ("B", "S"):
            levels[i] = para
            k = i - 1
            while k >= 0 and orig[k] in ("WS", "FSI", "LRI", "RLI", "PDI", "BN", "LRE", "RLE", "LRO", "RLO", "PDF"):
                levels[k] = para
                k -= 1
    k = n - 1
    while k >= 0 and orig[k] in ("WS", "FSI", "LRI", "RLI", "PDI", "BN", "LRE", "RLE", "LRO", "RLO", "PDF"):
        levels[k] = para
        k -= 1
    return para, levels


def ref_bidi_order(levels: list[int]) -> list[int]:
    order = list(range(len(levels)))
    if not levels:
        return order
    hi = max(levels)
    lo = min((l for l in levels if l & 1), default=hi + 1)
    for lv in range(hi, lo - 1, -1):
        i = 0
        while i < len(order):
            if levels[order[i]] >= lv:
                j = i
                while j < len(order) and levels[order[j]] >= lv:
                    j += 1
                order[i:j] = reversed(order[i:j])
                i = j
            else:
                i += 1
    return order


def make_bidi_test_font() -> tuple[bytes, dict[int, int], dict[int, int]]:
    """Synthetic font mapping Latin, Arabic, Hebrew, digits, and parens to distinct glyph IDs."""
    mapping: dict[int, int] = {}
    advances: dict[int, int] = {}
    gid = 1
    for cp in range(0x20, 0x7F):
        mapping[cp] = gid
        advances[gid] = 300 + (gid % 7) * 20
        gid += 1
    for cp in [0x0627, 0x0628, 0x062D, 0x0631, 0x0633, 0x0639, 0x0644, 0x0645, 0x0660, 0x0661, 0x06F0, 0x06F1]:
        mapping[cp] = gid
        advances[gid] = 400 + (gid % 5) * 30
        gid += 1
    for cp in [0x05D0, 0x05D1, 0x05DC, 0x05DD, 0x05D5, 0x05E2, 0x05E9]:
        mapping[cp] = gid
        advances[gid] = 450 + (gid % 5) * 25
        gid += 1
    return make_base_font(mapping, advances=advances, num_glyphs=gid + 4), mapping, advances


def run_suite(cli: Path, tmp: Path) -> None:
    # 1. Synthetic GSUB Contextual (Lookup 5) Format 1 (glyph-based) & Format 2 (class-based)
    lk_s1 = make_lookup(1, 0, [sub_single2({1: 10, 2: 20, 3: 30, 4: 40})])
    lk_ctx5_f1 = make_lookup(5, 0, [sub_ctx_fmt1({
        1: [([2, 3], [(1, 0)])],   # A B C -> A 20 C
        2: [([3], [(0, 0)])],      # B C -> 20 C
    })])
    gsub_5_1 = make_ot_table(b"latn", [(b"liga", [1])], [lk_s1, lk_ctx5_f1])
    f_5_1 = make_base_font({ord("A"): 1, ord("B"): 2, ord("C"): 3, ord("D"): 4}, gsub=gsub_5_1)
    compare_exact(cli, tmp, "gsub5_fmt1_match", f_5_1, "ABCBCAD")
    compare_exact(cli, tmp, "gsub5_fmt1_nomatch", f_5_1, "ABD")

    # Format 2 (class-based): class 1 = {A, D}, class 2 = {B}, class 3 = {C}
    cls_in = make_classdef2([(1, 1, 1), (4, 4, 1), (2, 2, 2), (3, 3, 3)])
    lk_ctx5_f2 = make_lookup(5, 0, [sub_ctx_fmt2([1, 4], cls_in, 4, {
        1: [([2, 3], [(0, 0), (1, 0)])],
    })])
    gsub_5_2 = make_ot_table(b"latn", [(b"liga", [1])], [lk_s1, lk_ctx5_f2])
    f_5_2 = make_base_font({ord("A"): 1, ord("B"): 2, ord("C"): 3, ord("D"): 4}, gsub=gsub_5_2)
    compare_exact(cli, tmp, "gsub5_fmt2_match", f_5_2, "ABCDBC")
    compare_exact(cli, tmp, "gsub5_fmt2_nomatch", f_5_2, "ABDC")
    print("PASS GSUB Lookup 5 Formats 1 & 2 exact vs hb-shape")

    # 2. Synthetic GSUB Chaining Contextual (Lookup 6) Format 1 & Format 2 (incl. nullable back/look ClassDefs)
    lk_ctx6_f1 = make_lookup(6, 0, [sub_chain_fmt1({
        2: [([1], [], [3], [(0, 0)])],          # A | B | C -> A 20 C
        1: [([4], [2], [3], [(1, 0)])],         # D | A B | C -> D A 20 C
    })])
    gsub_6_1 = make_ot_table(b"latn", [(b"liga", [1])], [lk_s1, lk_ctx6_f1])
    f_6_1 = make_base_font({ord("A"): 1, ord("B"): 2, ord("C"): 3, ord("D"): 4}, gsub=gsub_6_1)
    compare_exact(cli, tmp, "gsub6_fmt1_match", f_6_1, "ABCDABC")
    compare_exact(cli, tmp, "gsub6_fmt1_nomatch", f_6_1, "BCAB")

    back_cls = make_classdef1(1, [1, 0, 0, 2])  # A->1, D->2
    look_cls = make_classdef1(3, [1])           # C->1
    lk_ctx6_f2 = make_lookup(6, 0, [sub_chain_fmt2(
        [2], back_cls, cls_in, look_cls, 4,
        {2: [([1], [], [1], [(0, 0)]), ([2], [], [1], [(0, 0)])]},
    )])
    gsub_6_2 = make_ot_table(b"latn", [(b"liga", [1])], [lk_s1, lk_ctx6_f2])
    f_6_2 = make_base_font({ord("A"): 1, ord("B"): 2, ord("C"): 3, ord("D"): 4}, gsub=gsub_6_2)
    compare_exact(cli, tmp, "gsub6_fmt2_match", f_6_2, "ABCDBC")
    compare_exact(cli, tmp, "gsub6_fmt2_null", f_6_2, "BBC")
    # Nullable backClassDef (0) with backtrackCount == 0
    lk_ctx6_f2_noback = make_lookup(6, 0, [sub_chain_fmt2(
        [2], b"", cls_in, look_cls, 4,
        {2: [([], [], [1], [(0, 0)])]},
    )])
    gsub_6_2_nb = make_ot_table(b"latn", [(b"liga", [1])], [lk_s1, lk_ctx6_f2_noback])
    f_6_2_nb = make_base_font({ord("A"): 1, ord("B"): 2, ord("C"): 3, ord("D"): 4}, gsub=gsub_6_2_nb)
    compare_exact(cli, tmp, "gsub6_fmt2_noback", f_6_2_nb, "BCBD")
    print("PASS GSUB Lookup 6 Formats 1 & 2 exact vs hb-shape")

    # 3. Synthetic GPOS Contextual (Lookup 7) Formats 1 & 2 and Chained (Lookup 8) Formats 1 & 2
    lk_pos1 = make_lookup(1, 0, [sub_single_pos_fmt1([2], x_place=15, y_place=-20, x_adv=40)])
    lk_pos7_f1 = make_lookup(7, 0, [sub_ctx_fmt1({1: [([2, 3], [(1, 0)])]})])
    gpos_7_1 = make_ot_table(b"latn", [(b"kern", [1])], [lk_pos1, lk_pos7_f1])
    f_7_1 = make_base_font({ord("A"): 1, ord("B"): 2, ord("C"): 3, ord("D"): 4}, gpos=gpos_7_1)
    compare_exact(cli, tmp, "gpos7_fmt1", f_7_1, "ABCABD")

    lk_pos7_f2 = make_lookup(7, 0, [sub_ctx_fmt2([1, 4], cls_in, 4, {1: [([2, 3], [(1, 0)])]})])
    gpos_7_2 = make_ot_table(b"latn", [(b"kern", [1])], [lk_pos1, lk_pos7_f2])
    f_7_2 = make_base_font({ord("A"): 1, ord("B"): 2, ord("C"): 3, ord("D"): 4}, gpos=gpos_7_2)
    compare_exact(cli, tmp, "gpos7_fmt2", f_7_2, "ABCDBCABD")

    lk_pos8_f1 = make_lookup(8, 0, [sub_chain_fmt1({2: [([1], [], [3], [(0, 0)])]})])
    gpos_8_1 = make_ot_table(b"latn", [(b"kern", [1])], [lk_pos1, lk_pos8_f1])
    f_8_1 = make_base_font({ord("A"): 1, ord("B"): 2, ord("C"): 3, ord("D"): 4}, gpos=gpos_8_1)
    compare_exact(cli, tmp, "gpos8_fmt1", f_8_1, "ABCDBA")

    lk_pos8_f2 = make_lookup(8, 0, [sub_chain_fmt2(
        [2], back_cls, cls_in, look_cls, 4, {2: [([1], [], [1], [(0, 0)])]},
    )])
    gpos_8_2 = make_ot_table(b"latn", [(b"kern", [1])], [lk_pos1, lk_pos8_f2])
    f_8_2 = make_base_font({ord("A"): 1, ord("B"): 2, ord("C"): 3, ord("D"): 4}, gpos=gpos_8_2)
    compare_exact(cli, tmp, "gpos8_fmt2", f_8_2, "ABCDBC")
    print("PASS GPOS Lookups 7 & 8 Formats 1 & 2 exact vs hb-shape")

    # 4. GDEF Mark Filtering Sets (UseMarkFilteringSet = 0x0010 + MarkGlyphSetsDef)
    # A=1 (base), B=2 (base), m1=U+0301 -> 5 (mark, in set 0), m2=U+0302 -> 6 (mark, NOT in set 0), lig=7
    # Ligature A+B -> 7 with UseMarkFilteringSet(0):
    #   - A + m2 + B -> m2 is NOT in set 0, so skipped -> ligates to [7, m2]!
    #   - A + m1 + B -> m1 IS in set 0, so NOT skipped -> blocks A+B ligature -> [1, m1, 2]!
    gdef_mfs = make_gdef(
        glyph_class=make_classdef2([(1, 2, 1), (5, 6, 3), (7, 7, 2)]),
        mark_sets=[make_cov1([5]), make_cov1([6])],
    )
    lk_liga_mfs = make_lookup(4, 0x0010, [sub_liga(1, [2], 7)], mark_filtering_set=0)
    gsub_mfs = make_ot_table(b"latn", [(b"liga", [0])], [lk_liga_mfs])
    f_mfs = make_base_font(
        {ord("A"): 1, ord("B"): 2, 0x0301: 5, 0x0302: 6},
        advances={1: 500, 2: 500, 5: 0, 6: 0, 7: 700},
        gsub=gsub_mfs,
        gdef=gdef_mfs,
    )
    compare_exact(cli, tmp, "gdef_mfs_skip", f_mfs, "A\u0302B")
    compare_exact(cli, tmp, "gdef_mfs_block", f_mfs, "A\u0301B")

    # GDEF MarkFilteringSet in Chaining Contextual Lookup 6 Format 3 (backtrack across skipped mark)
    lk_s1_mfs = make_lookup(1, 0, [sub_single2({2: 20})])
    lk_ctx6_mfs = make_lookup(6, 0x0010, [sub_chain_fmt1({2: [([1], [], [], [(0, 0)])]})], mark_filtering_set=0)
    gsub_ctx_mfs = make_ot_table(b"latn", [(b"liga", [1])], [lk_s1_mfs, lk_ctx6_mfs])
    f_ctx_mfs = make_base_font(
        {ord("A"): 1, ord("B"): 2, 0x0301: 5, 0x0302: 6},
        advances={1: 500, 2: 500, 5: 0, 6: 0, 20: 600},
        gsub=gsub_ctx_mfs,
        gdef=gdef_mfs,
    )
    compare_exact(cli, tmp, "gdef_ctx_mfs_skip", f_ctx_mfs, "A\u0302B")
    compare_exact(cli, tmp, "gdef_ctx_mfs_block", f_ctx_mfs, "A\u0301B")

    # MarkAttachClassDef (0x0100 = class 1 only)
    gdef_mac = make_gdef(
        glyph_class=make_classdef2([(1, 2, 1), (5, 6, 3), (7, 7, 2)]),
        mark_attach=make_classdef1(5, [1, 2]),
    )
    lk_liga_mac = make_lookup(4, 0x0100, [sub_liga(1, [2], 7)])
    gsub_mac = make_ot_table(b"latn", [(b"liga", [0])], [lk_liga_mac])
    f_mac = make_base_font(
        {ord("A"): 1, ord("B"): 2, 0x0301: 5, 0x0302: 6},
        advances={1: 500, 2: 500, 5: 0, 6: 0, 7: 700},
        gsub=gsub_mac,
        gdef=gdef_mac,
    )
    compare_exact(cli, tmp, "gdef_mac_skip", f_mac, "A\u0302B")
    compare_exact(cli, tmp, "gdef_mac_block", f_mac, "A\u0301B")

    # Invalid markFilteringSet index must fail closed (InvalidData)
    lk_bad_mfs = make_lookup(4, 0x0010, [sub_liga(1, [2], 7)], mark_filtering_set=9)
    f_bad_mfs = make_base_font(
        {ord("A"): 1, ord("B"): 2, 0x0301: 5},
        gsub=make_ot_table(b"latn", [(b"liga", [0])], [lk_bad_mfs]),
        gdef=gdef_mfs,
    )
    bad_p = tmp / "bad_mfs.ttf"
    bad_p.write_bytes(f_bad_mfs)
    br = run_cli(cli, tmp, ["font-layout", bad_p.name, "A\u0301B"])
    assert br.returncode == 1 and b"InvalidData" in br.stderr, br
    print("PASS GDEF MarkGlyphSetsDef / MarkAttachClassDef exact vs hb-shape + fail-closed")

    # 5. Real system fonts with MarkGlyphSetsDef / Format 1 & 2 / MarkAttachClassDef
    sys_checks = [
        ("/System/Library/Fonts/SFArabic.ttf", ["سلام", "بِسْمِ", "اللَّهِ", "عَرَبِيّ", "لَا", "مرحبا بالعالم"]),
        ("/System/Library/Fonts/SFHebrew.ttf", ["שָׁלוֹם", "דָֽף", "בַּ", "שָּׁ", "עוֹלָם"]),
        ("/System/Library/Fonts/Supplemental/Times New Roman.ttf", ["office fi fl", "שָׁלוֹם", "سلام"]),
        ("/System/Library/Fonts/Supplemental/STIXTwoText.ttf", ["office fi fl", "Slime"]),
    ]
    for font_path, words in sys_checks:
        p = Path(font_path)
        if not p.exists():
            continue
        dst = tmp / p.name.replace(" ", "_")
        dst.write_bytes(p.read_bytes())
        for w in words:
            want = hb_shape(dst, w)
            res = run_cli(cli, tmp, ["font-layout", dst.name, w])
            assert res.returncode == 0, (p.name, w, res.stderr.decode())
            got = parse_layout(res.stdout)
            assert got == want, f"system font {p.name} {w!r}:\n  got ={got}\n  want={want}"
        print(f"PASS real system font exact vs hb-shape: {p.name} ({len(words)} phrases)")

    # 6. UAX #9 Bidirectional Algorithm mixed paragraph verification (vs Python UAX #9 + hb-shape)
    bidi_bytes, cmap_back, adv_map = make_bidi_test_font()
    bidi_font = tmp / "bidi.ttf"
    bidi_font.write_bytes(bidi_bytes)
    bidi_cases = [
        "hello world",
        "abc שלום def",
        "abc سلام def",
        "مرحبا 123 عالم",
        "Hello سلام 123 world",
        "a (שלום) b",
        "שלום (abc) עולם",
        "ا (abc) ب",
        "abc \u0660\u0661 def",
        "abc \u06F0\u06F1 def",
        "سلام \u06F0\u06F1",
        "שלום [a] (b)",
        "a שלום سلام b",
        "ab \u202eCD\u202c ef",
        "\u2067abc\u2069!",
    ]

    for text in bidi_cases:
        para, levels = ref_bidi_levels(text)
        order = ref_bidi_order(levels)
        byte_offsets = []
        cur_b = 0
        for ch in text:
            byte_offsets.append(cur_b)
            cur_b += len(ch.encode("utf-8"))
        expected = []
        for idx in order:
            ch = text[idx]
            cp = ord(ch)
            if unicodedata.bidirectional(ch) in ("RLE", "LRE", "RLO", "LRO", "PDF", "LRI", "RLI", "FSI", "PDI"):
                continue
            if levels[idx] & 1 and cp in BIDI_MIRROR:
                cp = BIDI_MIRROR[cp]
            g = cmap_back[cp]
            expected.append((g, adv_map[g], byte_offsets[idx], 0, 0))
        res = run_cli(cli, tmp, ["font-layout", bidi_font.name, text])
        assert res.returncode == 0, (ascii(text), res.stderr.decode())
        got = parse_layout(res.stdout)
        assert got == expected, f"bidi {ascii(text)} para={para} levels={levels}:\n  got ={got}\n  want={expected}"
    print(f"PASS UAX #9 Bidi paragraph itemization/brackets/isolates/L2/mirror ({len(bidi_cases)} cases)")

    # 7. Negative/bounds checks for malformed contextual Format 1 & 2 subtables
    bad_ctx1 = struct.pack(">HHHHH", 1, 10, 1, 10, 1) + make_cov1([1])  # truncated RuleSet
    bad_f = make_base_font({ord("A"): 1}, gsub=make_ot_table(b"latn", [(b"liga", [0])], [make_lookup(5, 0, [bad_ctx1])]))
    bf = tmp / "bad_ctx1.ttf"
    bf.write_bytes(bad_f)
    r_bad = run_cli(cli, tmp, ["font-layout", bf.name, "A"])
    assert r_bad.returncode == 1, r_bad

    # Recursive ctx format 1 -> format 1 must fail closed (UnsupportedFeature)
    rec_f1 = make_lookup(5, 0, [sub_ctx_fmt1({1: [([], [(0, 0)])]})])
    f_rec1 = make_base_font({ord("A"): 1}, gsub=make_ot_table(b"latn", [(b"liga", [0])], [rec_f1]))
    rf1 = tmp / "rec_ctx1.ttf"
    rf1.write_bytes(f_rec1)
    rr1 = run_cli(cli, tmp, ["font-layout", rf1.name, "A"])
    assert rr1.returncode == 1 and b"UnsupportedFeature" in rr1.stderr, rr1
    print("PASS negative/bounds controls for contextual Format 1/2 & recursion")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as td:
        run_suite(Path(sys.argv[1]).resolve(), Path(td))
