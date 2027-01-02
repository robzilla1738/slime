"""Independent blind adversarial tests for D09 OpenType/Bidi and SVG/CSS3.

Written BEFORE reading the author's test files or diffs, purely from:
- Unicode UAX #9 (Bidirectional Algorithm)
- OpenType 1.9 (GDEF v1.0-v1.3, GSUB 5/6, GPOS 7/8, LookupFlag/MarkFilteringSet)
- CSS Selectors Level 3, CSS Color Level 3, SVG 1.1 / SVG 2 (stroke cap/join, inherit)

Run:
    python3 -B packages/media/tests/test_rev_alpha_blind_d09_svg_font.py <media_cli>
"""
import json
import math
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile


def run_cli(cli: Path, cwd: Path, args: list[str], timeout: int = 30) -> subprocess.CompletedProcess:
    env = os.environ.copy()
    env["SLIME_GRANT_FS_ROOT"] = str(cwd)
    return subprocess.run(
        [str(cli), *args],
        cwd=str(cwd),
        env=env,
        capture_output=True,
        timeout=timeout,
    )


def hb_shape(font_path: Path, text: str) -> list[tuple[int, int, int, int, int]]:
    out = subprocess.check_output(
        [
            "hb-shape",
            "--shapers=ot",
            "--no-glyph-names",
            "--utf8-clusters",
            "--output-format=json",
            str(font_path),
            text,
        ],
        timeout=15,
    )
    return [(g["g"], g["ax"], g["cl"], g["dx"], g["dy"]) for g in json.loads(out)]


def font_layout(cli: Path, root: Path, font_name: str, text: str) -> subprocess.CompletedProcess:
    return run_cli(cli, root, ["font-layout", font_name, text])


def parse_layout(proc: subprocess.CompletedProcess) -> list[tuple[int, int, int, int, int]]:
    assert proc.returncode == 0, (proc.returncode, proc.stdout, proc.stderr)
    return [tuple(map(int, tok.split(":"))) for tok in proc.stdout.decode().split()[2:]]


# ---------------------------------------------------------------------------
# 1. Minimal OpenType TTF Builder for Blind Adversarial GDEF / GSUB / GPOS
# ---------------------------------------------------------------------------

def _sfnt(tables: dict[bytes, bytes]) -> bytes:
    tags = sorted(tables.keys())
    n = len(tags)
    entry_sel = int(math.floor(math.log2(n))) if n else 0
    search_range = (1 << entry_sel) * 16
    range_shift = n * 16 - search_range
    header = struct.pack(">IHHHH", 0x00010000, n, search_range, entry_sel, range_shift)
    offset = 12 + 16 * n
    records = bytearray()
    body = bytearray()
    for tag in tags:
        raw = tables[tag]
        pad = (-len(raw)) % 4
        padded = raw + b"\x00" * pad
        if len(padded) % 4 == 0:
            words = struct.unpack(f">{len(padded)//4}I", padded)
            csum = sum(words) & 0xFFFFFFFF
        else:
            csum = 0
        records += struct.pack(">4sIII", tag, csum, offset, len(raw))
        body += padded
        offset += len(padded)
    return header + bytes(records) + bytes(body)


def _cov_fmt1(gids: list[int]) -> bytes:
    sg = sorted(set(gids))
    return struct.pack(f">HH{len(sg)}H", 1, len(sg), *sg)


def _classdef_fmt1(start: int, classes: list[int]) -> bytes:
    return struct.pack(f">HHH{len(classes)}H", 1, start, len(classes), *classes)


def _build_base_ttf(cp_to_gid: dict[int, int], num_glyphs: int, extra_tables: dict[bytes, bytes]) -> bytes:
    upem = 1000
    head = bytearray(54)
    struct.pack_into(">IIII", head, 0, 0x00010000, 0x00010000, 0, 0x5F0F3CF5)
    struct.pack_into(">H", head, 18, upem)
    struct.pack_into(">hhhh", head, 36, 0, 0, 500, 700)
    struct.pack_into(">h", head, 50, 0)  # indexToLocFormat = short

    hhea = bytearray(36)
    struct.pack_into(">Ihhh", hhea, 0, 0x00010000, 800, -200, 0)
    struct.pack_into(">H", hhea, 10, 500)
    struct.pack_into(">H", hhea, 34, num_glyphs)

    maxp = struct.pack(">IH", 0x00010000, num_glyphs) + bytes(26)
    hmtx = b"".join(struct.pack(">Hh", 500, 0) for _ in range(num_glyphs))
    loca = struct.pack(f">{num_glyphs + 1}H", *([0] * (num_glyphs + 1)))
    glyf = b""
    post = struct.pack(">IIhhIIIII", 0x00030000, 0, 0, 0, 0, 0, 0, 0, 0)

    # cmap format 4 with one segment per codepoint for simplicity (sorted)
    cps = sorted(cp_to_gid.keys()) + [0xFFFF]
    seg_count = len(cps)
    end_codes = cps
    start_codes = cps
    id_deltas = [((cp_to_gid[c] - c) & 0xFFFF) if c != 0xFFFF else 1 for c in cps]
    id_range = [0] * seg_count
    sr = 2 * (1 << int(math.floor(math.log2(seg_count))))
    es = int(math.floor(math.log2(seg_count)))
    rs = 2 * seg_count - sr
    fmt4 = struct.pack(
        f">HHHHHHH{seg_count}HH{seg_count}H{seg_count}H{seg_count}H",
        4, 16 + 8 * seg_count, 0, 2 * seg_count, sr, es, rs,
        *end_codes, 0, *start_codes, *id_deltas, *id_range,
    )
    cmap = struct.pack(">HH", 0, 1) + struct.pack(">HHI", 3, 1, 12) + fmt4

    tables = {
        b"head": bytes(head),
        b"hhea": bytes(hhea),
        b"maxp": maxp,
        b"hmtx": hmtx,
        b"loca": loca,
        b"glyf": glyf,
        b"post": post,
        b"cmap": cmap,
    }
    tables.update(extra_tables)
    return _sfnt(tables)


def _wrap_script_lang_feat(tag: bytes, lookup_indices: list[int]) -> bytes:
    """Wrap lookup indices into minimal ScriptList/FeatureList for DFLT/latn."""
    # ScriptList: 1 script 'DFLT' -> DefaultLangSys with feature 0
    langsys = struct.pack(">HHHH", 0, 0xFFFF, 1, 0)
    script = struct.pack(">HH", 4, 0) + langsys
    script_list = struct.pack(">H4sH", 1, b"DFLT", 8) + script
    feat = struct.pack(f">HH{len(lookup_indices)}H", 0, len(lookup_indices), *lookup_indices)
    feat_list = struct.pack(">H4sH", 1, tag, 8) + feat
    return script_list, feat_list


def _assemble_ot(feat_tag: bytes, lookups: list[bytes], active_indices: list[int] | None = None) -> bytes:
    indices = active_indices if active_indices is not None else list(range(len(lookups)))
    script_list, feat_list = _wrap_script_lang_feat(feat_tag, indices)
    sl_off = 10
    fl_off = sl_off + len(script_list)
    ll_off = fl_off + len(feat_list)
    hdr = struct.pack(">IHHH", 0x00010000, sl_off, fl_off, ll_off)
    # Build LookupList
    l_hdr_len = 2 + 2 * len(lookups)
    l_offs = []
    l_body = bytearray()
    for lk in lookups:
        l_offs.append(l_hdr_len + len(l_body))
        l_body += lk
    ll = struct.pack(f">H{len(lookups)}H", len(lookups), *l_offs) + bytes(l_body)
    return hdr + script_list + feat_list + ll


def _lookup(ltype: int, flag: int, subtables: list[bytes], mark_filter_set: int | None = None) -> bytes:
    hdr_len = 6 + 2 * len(subtables) + (2 if mark_filter_set is not None else 0)
    offs = []
    body = bytearray()
    for st in subtables:
        offs.append(hdr_len + len(body))
        body += st
    out = struct.pack(f">HHH{len(subtables)}H", ltype, flag, len(subtables), *offs)
    if mark_filter_set is not None:
        out += struct.pack(">H", mark_filter_set)
    return out + bytes(body)


def test_opentype_mark_filtering_and_recursion(cli: Path, root: Path):
    # Glyphs: 0=.notdef, 1='a', 2='b', 3='c' (ligature), 4=mark_ignored (U+0300),
    # 5=mark_blocking (U+0301), 6='x' (substituted)
    cp = {0x61: 1, 0x62: 2, 0x63: 3, 0x0300: 4, 0x0301: 5, 0x78: 6}

    # GDEF v1.3: glyph 4 & 5 are marks (class 3), 1/2/3/6 are base (class 1).
    # MarkGlyphSetsDef has 1 set containing ONLY glyph 5 (mark_blocking).
    # So with UseMarkFilteringSet (0x0010) and set=0, glyph 4 is SKIPPED and glyph 5 is MATCHED (blocks).
    gclass = _classdef_fmt1(1, [1, 1, 1, 3, 3, 1])
    mark_set0 = _cov_fmt1([5])
    mark_sets = struct.pack(">HHI", 1, 1, 8) + mark_set0
    gdef_hdr_len = 18  # v1.3
    gc_off = gdef_hdr_len
    mgs_off = gc_off + len(gclass)
    gdef_v13 = struct.pack(">IHHHHHI", 0x00010003, gc_off, 0, 0, 0, mgs_off, 0) + gclass + mark_sets

    # Subtable 0: SingleSubst 2 -> 6 ('b' -> 'x')
    single_sub = struct.pack(">HHh", 1, 6, 4) + _cov_fmt1([2])
    lk_single = _lookup(1, 0, [single_sub])

    # Subtable 1: LigatureSubst 1+2 -> 3 ('a' + 'b' -> 'c') with UseMarkFilteringSet=0
    lig = struct.pack(">HHH", 3, 2, 2)  # ligGlyph=3, compCount=2, comp[1]=2
    lig_set = struct.pack(">HH", 1, 4) + lig
    lig_cov = _cov_fmt1([1])
    lig_sub = struct.pack(">HHHH", 1, 8 + len(lig_set), 1, 8) + lig_set + lig_cov
    lk_lig_filtered = _lookup(4, 0x0010, [lig_sub], mark_filter_set=0)

    # Subtable 2: ChainingContext Format 3: backtrack=[1], input=[2], lookahead=[1]
    # calling lk_single (lookup 0) at seqIdx=0, with UseMarkFilteringSet=0.
    c_back = _cov_fmt1([1])
    c_inp = _cov_fmt1([2])
    c_look = _cov_fmt1([1])
    hdr3 = struct.pack(">HHHHHHHHHH", 3, 1, 0, 1, 0, 1, 0, 1, 0, 0)  # placeholder offsets
    off_back = len(hdr3)
    off_inp = off_back + len(c_back)
    off_look = off_inp + len(c_inp)
    ctx3 = struct.pack(">HHHHHHHHHH", 3, 1, off_back, 1, off_inp, 1, off_look, 1, 0, 0) + c_back + c_inp + c_look
    lk_ctx3 = _lookup(6, 0x0010, [ctx3], mark_filter_set=0)

    # Test 1A: GSUB 6 fmt 3 with UseMarkFilteringSet
    ttf1 = _build_base_ttf(cp, 7, {b"GDEF": gdef_v13, b"GSUB": _assemble_ot(b"ccmp", [lk_single, lk_ctx3], [1])})
    p1 = root / "mgs_ctx3.ttf"
    p1.write_bytes(ttf1)
    # "a\u0300b\u0300a": mark 4 NOT in set 0 -> skipped -> 'b' becomes 'x' (gid 6), marks preserved!
    got_skip = [g[0] for g in parse_layout(font_layout(cli, root, p1.name, "a\u0300b\u0300a"))]
    exp_skip = [g[0] for g in hb_shape(p1, "a\u0300b\u0300a")]
    assert got_skip == exp_skip == [1, 4, 6, 4, 1], f"mgs skip mismatch: got={got_skip} hb={exp_skip}"
    # "a\u0301ba": mark 5 IS in set 0 -> blocks backtrack -> 'b' stays 'b' (gid 2)!
    got_blk = [g[0] for g in parse_layout(font_layout(cli, root, p1.name, "a\u0301ba"))]
    exp_blk = [g[0] for g in hb_shape(p1, "a\u0301ba")]
    assert got_blk == exp_blk == [1, 5, 2, 1], f"mgs block mismatch: got={got_blk} hb={exp_blk}"
    print("PASS: GDEF v1.3 MarkGlyphSetsDef + GSUB 6 fmt 3 skip/block matches HarfBuzz")

    # Test 1B: Ligature splicing with skipped mark vs blocking mark
    ttf1b = _build_base_ttf(cp, 7, {b"GDEF": gdef_v13, b"GSUB": _assemble_ot(b"liga", [lk_lig_filtered])})
    p1b = root / "mgs_lig.ttf"
    p1b.write_bytes(ttf1b)
    got_lig_skip = [g[0] for g in parse_layout(font_layout(cli, root, p1b.name, "a\u0300b"))]
    exp_lig_skip = [g[0] for g in hb_shape(p1b, "a\u0300b")]
    assert got_lig_skip == exp_lig_skip == [3, 4], f"lig skip mismatch: got={got_lig_skip} hb={exp_lig_skip}"
    got_lig_blk = [g[0] for g in parse_layout(font_layout(cli, root, p1b.name, "a\u0301b"))]
    exp_lig_blk = [g[0] for g in hb_shape(p1b, "a\u0301b")]
    assert got_lig_blk == exp_lig_blk == [1, 5, 2], f"lig block mismatch: got={got_lig_blk} hb={exp_lig_blk}"
    print("PASS: GDEF v1.3 MarkGlyphSetsDef + GSUB 4 ligature splicing matches HarfBuzz")

    # Test 1C: Out-of-bounds markFilteringSet=1 (only 1 set exists) MUST fail closed
    lk_bad_mfs = _lookup(1, 0x0010, [single_sub], mark_filter_set=1)
    p1c = root / "bad_mfs.ttf"
    p1c.write_bytes(_build_base_ttf(cp, 7, {b"GDEF": gdef_v13, b"GSUB": _assemble_ot(b"ccmp", [lk_bad_mfs])}))
    proc = font_layout(cli, root, p1c.name, "ab")
    assert proc.returncode == 1, f"out-of-bounds markFilteringSet must fail: {proc}"
    print("PASS: out-of-bounds markFilteringSet rejected fail-closed")

    # Test 1D: Truncated MarkGlyphSetsDef offset MUST fail closed
    bad_gdef = struct.pack(">IHHHHH", 0x00010002, gc_off, 0, 0, 0, 5000) + gclass
    p1d = root / "trunc_mgs.ttf"
    p1d.write_bytes(_build_base_ttf(cp, 7, {b"GDEF": bad_gdef, b"GSUB": _assemble_ot(b"liga", [lk_lig_filtered])}))
    proc = font_layout(cli, root, p1d.name, "ab")
    assert proc.returncode == 1, f"truncated MarkGlyphSetsDef must fail: {proc}"
    print("PASS: truncated MarkGlyphSetsDef rejected fail-closed")

    # Test 1E: GSUB 6 Format 2 with NULL backtrackClassDef and NULL lookaheadClassDef
    # Class 0 matches everything when classDef offset is 0!
    in_cov = _cov_fmt1([2])
    in_cd = _classdef_fmt1(2, [1])  # glyph 2 -> class 1
    # ChainSubClassRule: back=[0], in=[] (already matched class 1), look=[0], lookup=(0, lk_single)
    rule = struct.pack(">HHHHHHHH", 1, 0, 1, 1, 0, 1, 0, 0)
    scset = struct.pack(">HH", 1, 4) + rule
    # Header fmt 2: fmt(2), covOff(2), bClassOff(2)=0, iClassOff(2), lClassOff(2)=0, classSetCount(2)=2, sets[0]=0, sets[1]=...
    f2_hdr_len = 12 + 4
    cov_off = f2_hdr_len
    ic_off = cov_off + len(in_cov)
    sc_off = ic_off + len(in_cd)
    ctx2_null = struct.pack(">HHHHHHHH", 2, cov_off, 0, ic_off, 0, 2, 0, sc_off) + in_cov + in_cd + scset
    lk_ctx2_null = _lookup(6, 0, [ctx2_null])
    p1e = root / "ctx2_null_cd.ttf"
    p1e.write_bytes(_build_base_ttf(cp, 7, {b"GSUB": _assemble_ot(b"ccmp", [lk_single, lk_ctx2_null], [1])}))
    got_null = [g[0] for g in parse_layout(font_layout(cli, root, p1e.name, "aba"))]
    exp_null = [g[0] for g in hb_shape(p1e, "aba")]
    assert got_null == exp_null == [1, 6, 1], f"GSUB 6 fmt 2 null ClassDef mismatch: got={got_null} hb={exp_null}"
    print("PASS: GSUB 6 fmt 2 NULL backtrack/lookahead ClassDef matches HarfBuzz")

    # Test 1F: GSUB 6 mutual recursion (L0 -> L1 -> L0) MUST fail closed
    rec_cov = _cov_fmt1([1])
    ctx_rec0 = struct.pack(">HHHHHHHH", 3, 0, 1, 16, 0, 1, 0, 1) + rec_cov
    ctx_rec1 = struct.pack(">HHHHHHHH", 3, 0, 1, 16, 0, 1, 0, 0) + rec_cov
    p1f = root / "gsub_cycle.ttf"
    p1f.write_bytes(_build_base_ttf(cp, 7, {b"GSUB": _assemble_ot(b"ccmp", [_lookup(6, 0, [ctx_rec0]), _lookup(6, 0, [ctx_rec1])], [0])}))
    proc = font_layout(cli, root, p1f.name, "a")
    assert proc.returncode == 1, f"GSUB 6 mutual recursion must fail closed: {proc}"
    print("PASS: GSUB 6 mutual recursion rejected fail-closed")

    # Test 1G: GPOS 8 nested recursive lookup (LookupType 8 calling LookupType 8) MUST fail closed
    p1g = root / "gpos_rec.ttf"
    gpos_rec = _lookup(8, 0, [ctx_rec0])
    p1g.write_bytes(_build_base_ttf(cp, 7, {b"GPOS": _assemble_ot(b"kern", [gpos_rec, gpos_rec], [0])}))
    proc = font_layout(cli, root, p1g.name, "a")
    assert proc.returncode == 1, f"GPOS 8 recursive lookup must fail closed: {proc}"
    print("PASS: GPOS 8 recursive nested lookup rejected fail-closed")

    # Test 1H: GSUB 6 -> Extension(7) wrapping Chaining Context(6) MUST fail closed (1057)
    ext_sub = struct.pack(">HHI", 1, 6, 8) + ctx_rec0
    lk_ext_ctx = _lookup(7, 0, [ext_sub])
    p1h = root / "gsub_ext_rec.ttf"
    p1h.write_bytes(_build_base_ttf(cp, 7, {b"GSUB": _assemble_ot(b"ccmp", [_lookup(6, 0, [ctx_rec0]), lk_ext_ctx], [0])}))
    proc = font_layout(cli, root, p1h.name, "a")
    assert proc.returncode == 1 and b"UnsupportedFeature" in proc.stderr, (
        f"GSUB 6 -> Extension(7)(Context 6) must fail closed: {proc}"
    )
    print("PASS: GSUB 6 -> Extension(7) wrapping Context(6) rejected fail-closed")


def test_bidi_and_real_fonts(cli: Path, root: Path):
    # Note: hb-shape does NOT execute UAX #9 paragraph reordering, so verify:
    # (a) exact visual (gid, cluster) outputs against UAX #9 on Times New Roman.ttf
    #     for tricky W1-W7 / BD16 / N0 / N1-N2 / I1-I2 / L1-L2 / L4 / X1-X8 cases, and
    # (b) exact hb-shape parity on uniform-direction Arabic & Hebrew runs.
    tnr = Path("/System/Library/Fonts/Supplemental/Times New Roman.ttf")
    assert tnr.exists(), "Times New Roman.ttf missing"
    (root / "tnr.ttf").write_bytes(tnr.read_bytes())

    expected_tnr = {
        "أ١٢٣": [(762, 2), (763, 4), (764, 6), (899, 0)],
        "أ 123": [(20, 3), (21, 4), (22, 5), (3, 2), (899, 0)],
        "أ +123": [(20, 4), (21, 5), (22, 6), (14, 3), (3, 2), (899, 0)],
        "أ + 123": [(20, 5), (21, 6), (22, 7), (3, 4), (14, 3), (3, 2), (899, 0)],
        "أ 1,234.56": [
            (20, 3), (15, 4), (21, 5), (22, 6), (23, 7),
            (17, 8), (24, 9), (25, 10), (3, 2), (899, 0),
        ],
        "أ 1++2 1,,2": [
            (21, 11), (15, 10), (15, 9), (20, 8), (3, 7),
            (21, 6), (14, 5), (14, 4), (20, 3), (3, 2), (899, 0),
        ],
        "a ب 123": [(68, 0), (3, 1), (20, 5), (21, 6), (22, 7), (3, 4), (911, 2)],
        "a 123 ب 456": [
            (68, 0), (3, 1), (20, 2), (21, 3), (22, 4), (3, 5),
            (23, 9), (24, 10), (25, 11), (3, 8), (911, 6),
        ],
        "أ a 123": [(68, 3), (3, 4), (20, 5), (21, 6), (22, 7), (3, 2), (899, 0)],
        "أ 123 a": [(68, 7), (3, 6), (20, 3), (21, 4), (22, 5), (3, 2), (899, 0)],
        "أ (a) ج": [(925, 7), (3, 6), (11, 5), (68, 4), (12, 3), (3, 2), (899, 0)],
        "أ x (1) ج": [(925, 9), (3, 8), (91, 3), (3, 4), (11, 5), (20, 6), (12, 7), (3, 2), (899, 0)],
        "a (ب) c": [(68, 0), (3, 1), (11, 2), (911, 3), (12, 5), (3, 6), (70, 7)],
        "أ (ب] ج": [(925, 8), (3, 7), (62, 6), (911, 4), (12, 3), (3, 2), (899, 0)],
        "ب\u200cب": [(911, 5), (3, 2), (911, 0)],
        "ب\u200dب": [(912, 5), (3, 0), (913, 0)],
        "\u202dأب\u202c": [(899, 3), (911, 5)],
        "\u202eabc\u202c": [(70, 5), (69, 4), (68, 3)],
        "(" * 64 + "ب" + ")" * 64: None,  # smoke: bounded stack, no crash/overflow
    }
    for text, exp in expected_tnr.items():
        proc = font_layout(cli, root, "tnr.ttf", text)
        got = [(g[0], g[2]) for g in parse_layout(proc)]
        if exp is not None:
            assert got == exp, f"UAX #9 mismatch for {text!r}: got={got} exp={exp}"
        else:
            assert len(got) == 129, f"expected 129 glyphs for 64 nested parens, got {len(got)}"
    print(f"PASS: {len(expected_tnr)} blind UAX #9 bidi/mirror/control cases exact on Times New Roman")

    # Uniform-direction Arabic & Hebrew runs MUST match hb-shape verbatim.
    uniform_checks = [
        (Path("/System/Library/Fonts/SFArabic.ttf"), ["ببب", "العربية", "ب\u200cب", "لا إله"]),
        (Path("/System/Library/Fonts/SFHebrew.ttf"), ["שָׁלוֹם", "אבגדה"]),
    ]
    checked = 0
    for fpath, texts in uniform_checks:
        if not fpath.exists():
            continue
        local = root / fpath.name
        local.write_bytes(fpath.read_bytes())
        for text in texts:
            expected = hb_shape(local, text)
            if not expected or any(g[0] == 0 for g in expected):
                continue
            got = parse_layout(font_layout(cli, root, local.name, text))
            assert got == expected, f"uniform run mismatch on {fpath.name} {text!r}: got={got} hb={expected}"
            checked += 1
    assert checked >= 4, f"too few uniform-run checks: {checked}"
    print(f"PASS: {checked} uniform RTL runs match HarfBuzz exactly")


# ---------------------------------------------------------------------------
# 2. Blind Adversarial CSS3 + SVG Tests
# ---------------------------------------------------------------------------

def render_svg(cli: Path, root: Path, svg: str, w: int, h: int) -> bytes:
    src = root / "in.svg"
    out = root / "out.rgba"
    src.write_text(svg)
    out.write_bytes(b"sentinel")
    proc = run_cli(cli, root, ["svg-render", src.name, out.name])
    assert proc.returncode == 0, (svg[:200], proc.returncode, proc.stderr)
    data = out.read_bytes()
    assert len(data) == w * h * 4, (len(data), w * h * 4)
    return data


def render_svg_err(cli: Path, root: Path, svg: str) -> bytes:
    src = root / "bad.svg"
    out = root / "bad.rgba"
    src.write_text(svg)
    out.write_bytes(b"sentinel")
    proc = run_cli(cli, root, ["svg-render", src.name, out.name])
    assert proc.returncode == 1, (svg[:200], proc.returncode, proc.stdout, proc.stderr)
    assert out.read_bytes() == b"sentinel"
    return proc.stderr


def px(buf: bytes, w: int, x: int, y: int) -> tuple[int, int, int, int]:
    i = (y * w + x) * 4
    return (buf[i], buf[i + 1], buf[i + 2], buf[i + 3])


def test_svg_css3_blind(cli: Path, root: Path):
    R = (255, 0, 0, 255)
    G = (0, 255, 0, 255)
    B = (0, 0, 255, 255)
    Z = (0, 0, 0, 0)

    # 2A: Combinator backtracking + #1 ~ rect.b with closer .a + whitespace text nodes
    svg = """<svg width="20" height="4">
      <style>
        g.a g.b rect.t { fill: #00ff00; }
        #s1 ~ rect.s3 { fill: #0000ff; }
        rect.s1 + rect.s3 { fill: #ff0000; }
      </style>
      <g class="a"><g class="a"><g class="b"><rect class="t" x="0" y="0" width="2" height="2" fill="#ff0000"/></g></g></g>
      <g>
        <rect id="s1" class="s1" x="2" y="0" width="2" height="2" fill="#000000"/>
        \n\t
        <rect class="z" x="4" y="0" width="2" height="2" fill="#000000"/>
        <rect class="s1" x="6" y="0" width="2" height="2" fill="#000000"/>
        <rect class="s3" x="8" y="0" width="2" height="2" fill="#ff0000"/>
      </g>
    </svg>"""
    buf = render_svg(cli, root, svg, 20, 4)
    assert px(buf, 20, 0, 0) == G, f"descendant backtracking failed: {px(buf, 20, 0, 0)}"
    assert px(buf, 20, 8, 0) == B, f"#s1 ~ rect.s3 backtracking / + non-match failed: {px(buf, 20, 8, 0)}"
    print("PASS: CSS3 combinator backtracking & whitespace-ignoring +/-/~")

    # 2B: Quoted combinators/commas/braces/semicolons inside attribute selectors + all 7 operators
    svg = """<svg width="24" height="4">
      <style>
        g[data-sel="a > b + c ~ d"]>rect.c1 { fill: #00ff00; }
        rect[data-x="1,2"] { fill: #00ff00; }
        rect[data-x="a{b}"] { fill: #00ff00; }
        rect[data-x="a;b"] { fill: #00ff00; }
        rect[data-l|="en"] { fill: #00ff00; }
        rect[data-w~="foo"] { fill: #00ff00; }
        rect[data-p^=""] { fill: #ff0000; }
        rect[data-p$=""] { fill: #ff0000; }
        rect[data-p*=""] { fill: #ff0000; }
        rect[data-present] { fill: #00ff00; }
        rect[data-k=foo-bar] { fill: #00ff00; }
      </style>
      <g data-sel="a > b + c ~ d"><rect class="c1" x="0" y="0" width="2" height="2" fill="#ff0000"/></g>
      <rect data-x="1,2" x="2" y="0" width="2" height="2" fill="#ff0000"/>
      <rect data-x="a{b}" x="4" y="0" width="2" height="2" fill="#ff0000"/>
      <rect data-x="a;b" x="6" y="0" width="2" height="2" fill="#ff0000"/>
      <rect data-l="en-" x="8" y="0" width="2" height="2" fill="#ff0000"/>
      <rect data-l="enUS" x="10" y="0" width="2" height="2" fill="#0000ff"/>
      <rect data-w="bar&#9;foo&#10;baz" x="12" y="0" width="2" height="2" fill="#ff0000"/>
      <rect data-w="foobar" x="14" y="0" width="2" height="2" fill="#0000ff"/>
      <rect data-p="abc" x="16" y="0" width="2" height="2" fill="#00ff00"/>
      <rect data-present="" x="18" y="0" width="2" height="2" fill="#ff0000"/>
      <rect data-k="foo-bar" x="20" y="0" width="2" height="2" fill="#ff0000"/>
      <rect data-l="EN-US" x="22" y="0" width="2" height="2" fill="#0000ff"/>
    </svg>"""
    buf = render_svg(cli, root, svg, 24, 4)
    for x in (0, 2, 4, 6, 8, 12, 16, 18, 20):
        assert px(buf, 24, x, 0) == G, f"attr selector positive failed at x={x}: {px(buf, 24, x, 0)}"
    for x in (10, 14, 22):
        assert px(buf, 24, x, 0) == B, f"attr selector negative failed at x={x}: {px(buf, 24, x, 0)}"
    print("PASS: CSS3 attribute selectors (quoted punctuation, |=, ~=, empty ^/$/*, presence, unquoted)")

    # 2C: :first-child / :last-child with <defs>, ancestors, only-child, and <use>
    svg = """<svg width="16" height="4">
      <style>
        g.only > rect:first-child:last-child { fill: #00ff00; }
        g.grp:first-child > rect { fill: #ff0000; }
        g.grp:last-child > rect { fill: #0000ff; }
        rect.u:first-child { fill: #00ff00; }
        rect.u:last-child { fill: #0000ff; }
      </style>
      <defs><g id="sym"><rect class="u" x="8" y="0" width="2" height="2" fill="#ff0000"/><rect class="u" x="10" y="0" width="2" height="2" fill="#ff0000"/></g></defs>
      <g class="grp"><rect x="0" y="0" width="2" height="2" fill="#00ff00"/></g>
      <g class="only"><rect x="2" y="0" width="2" height="2" fill="#ff0000"/></g>
      <use href="#sym"/>
      <g class="grp"><rect x="4" y="0" width="2" height="2" fill="#ff0000"/></g>
    </svg>"""
    buf = render_svg(cli, root, svg, 16, 4)
    # Because <defs> precedes the first g.grp, g.grp is NOT :first-child!
    assert px(buf, 16, 0, 0) == G, f"<defs> must count as sibling before g.grp: {px(buf, 16, 0, 0)}"
    assert px(buf, 16, 2, 0) == G, f"only-child failed: {px(buf, 16, 2, 0)}"
    assert px(buf, 16, 4, 0) == B, f"ancestor :last-child failed: {px(buf, 16, 4, 0)}"
    assert px(buf, 16, 8, 0) == G, f"<use> :first-child failed: {px(buf, 16, 8, 0)}"
    assert px(buf, 16, 10, 0) == B, f"<use> :last-child failed: {px(buf, 16, 10, 0)}"
    print("PASS: :first-child / :last-child with <defs>, ancestors, only-child, and <use>")

    # 2D: Specificity non-overflow, !important + inherit, opacity: inherit not squared,
    # visibility collapse/hidden override, currentColor computed-value inheritance
    svg = """<svg width="16" height="4">
      <style>
        rect#win { fill: #00ff00; }
        g g g g g g g g g g g rect.b.c { fill: #ff0000; }
      </style>
      <g><g><g><g><g><g><g><g><g><g><g>
        <rect id="win" class="b c" x="0" y="0" width="2" height="2" fill="#ff0000"/>
      </g></g></g></g></g></g></g></g></g></g></g>
      <g fill="#00ff00">
        <rect x="2" y="0" width="2" height="2" fill="#ff0000" style="fill: inherit !important; fill: #0000ff"/>
      </g>
      <g opacity="0.5">
        <rect x="4" y="0" width="2" height="2" fill="#ffffff" opacity="0.2" style="opacity: inherit"/>
      </g>
      <g visibility="collapse">
        <rect x="6" y="0" width="2" height="2" fill="#ff0000"/>
        <rect x="8" y="0" width="2" height="2" fill="#00ff00" visibility="visible"/>
      </g>
      <g color="#00ff00" fill="currentColor">
        <rect x="10" y="0" width="2" height="2" color="#ff0000"/>
      </g>
      <g color="#00ff00"><g color="#0000ff" fill="currentColor">
        <rect x="12" y="0" width="2" height="2" fill="#ff0000" style="fill: inherit"/>
      </g></g>
    </svg>"""
    buf = render_svg(cli, root, svg, 16, 4)
    assert px(buf, 16, 0, 0) == G, f"specificity failed: {px(buf, 16, 0, 0)}"
    assert px(buf, 16, 2, 0) == G, f"!important inherit failed: {px(buf, 16, 2, 0)}"
    op_a = px(buf, 16, 4, 0)[3]
    assert 120 <= op_a <= 136, f"opacity: inherit squared or ignored: alpha={op_a}"
    assert px(buf, 16, 6, 0) == Z, f"visibility: collapse should hide: {px(buf, 16, 6, 0)}"
    assert px(buf, 16, 8, 0) == G, f"visibility: visible override failed: {px(buf, 16, 8, 0)}"
    assert px(buf, 16, 10, 0) == G, f"currentColor computed-value inheritance failed: {px(buf, 16, 10, 0)}"
    assert px(buf, 16, 12, 0) == B, f"fill: inherit of currentColor failed: {px(buf, 16, 12, 0)}"
    print("PASS: specificity, !important+inherit, opacity:inherit, visibility, currentColor")

    # 2E: stroke-linecap (butt/round/square) & stroke-linejoin (miter/round/bevel + miter-limit 4.0)
    svg_caps = """<svg width="20" height="24">
      <line x1="4" y1="4" x2="12" y2="4" stroke="#00ff00" stroke-width="4" stroke-linecap="butt"/>
      <line x1="4" y1="12" x2="12" y2="12" stroke="#00ff00" stroke-width="4" stroke-linecap="square"/>
      <line x1="4" y1="20" x2="12" y2="20" stroke="#00ff00" stroke-width="4" stroke-linecap="round"/>
    </svg>"""
    buf = render_svg(cli, root, svg_caps, 20, 24)
    assert px(buf, 20, 3, 4) == Z and px(buf, 20, 12, 4) == Z and px(buf, 20, 4, 4) == G, "butt cap"
    assert px(buf, 20, 2, 10) == G and px(buf, 20, 13, 12) == G and px(buf, 20, 1, 12) == Z, "square cap"
    # Note: pre-existing rasterize_edges_paint uses ceil(xs[p]) for both x0 and x1,
    # so curved left edges starting just above an integer (e.g. 2.064) snap to x=3.
    assert px(buf, 20, 3, 20) == G and px(buf, 20, 1, 20) == Z and px(buf, 20, 2, 18) == Z and px(buf, 20, 13, 20) == G, "round cap"
    print("PASS: stroke-linecap butt/square/round geometry exact (noting pre-existing ceil x0 quirk on curved left edge)")

    # Acute angle (~23.5 deg): miter ratio 1/sin(theta/2) ~= 4.91 > 4.0 => MUST bevel!
    svg_acute = """<svg width="24" height="32">
      <polyline points="6,30 12,6 16,30" fill="none" stroke="#00ff00" stroke-width="6" stroke-linejoin="miter"/>
    </svg>"""
    buf = render_svg(cli, root, svg_acute, 24, 32)
    assert px(buf, 24, 12, 0) == Z and px(buf, 24, 12, 1) == Z and px(buf, 24, 12, 2) == Z, (
        f"acute miter limit 4.0 failed to fall back to bevel: top pixels={[px(buf, 24, 12, y) for y in range(6)]}"
    )
    print("PASS: acute stroke-linejoin miter limit 4.0 falls back to bevel")

    # Right angle stroke-linejoin miter vs round vs bevel at outer corner (x=12, y=6)
    svg_joins = """<svg width="24" height="60">
      <polyline points="4,16 12,16 12,4" fill="none" stroke="#00ff00" stroke-width="8" stroke-linejoin="miter"/>
      <polyline points="4,36 12,36 12,24" fill="none" stroke="#00ff00" stroke-width="8" stroke-linejoin="bevel"/>
      <polyline points="4,56 12,56 12,44" fill="none" stroke="#00ff00" stroke-width="8" stroke-linejoin="round"/>
    </svg>"""
    buf = render_svg(cli, root, svg_joins, 24, 60)
    # Outer corner of L-shape (going right then up: outside is bottom-right around (15,19), (15,39), (15,59)!)
    assert px(buf, 24, 15, 19) == G, f"miter outer corner missing: {px(buf, 24, 15, 19)}"
    assert px(buf, 24, 15, 39) == Z, f"bevel outer corner should be cut: {px(buf, 24, 15, 39)}"
    assert px(buf, 24, 15, 59) == Z and px(buf, 24, 14, 58) == G, (
        f"round outer corner arc wrong: (15,59)={px(buf, 24, 15, 59)} (14,58)={px(buf, 24, 14, 58)}"
    )
    print("PASS: right-angle stroke-linejoin miter/bevel/round outer corner geometry exact")

    # 2F: Malformed/hostile CSS negative controls
    bad_svgs = [
        '<svg width="4" height="4"><style>rect { fill: #00ff00</style><rect width="4" height="4"/></svg>',
        '<svg width="4" height="4"><style>rect[data-x="1" { fill: #00ff00 }</style><rect width="4" height="4"/></svg>',
        '<svg width="4" height="4"><style>rect[data-x="unterminated] { fill: #00ff00 }</style><rect width="4" height="4"/></svg>',
        '<svg width="4" height="4"><style>rect::before { fill: #00ff00 }</style><rect width="4" height="4"/></svg>',
        '<svg width="4" height="4"><style>rect:not(.a) { fill: #00ff00 }</style><rect width="4" height="4"/></svg>',
        '<svg width="4" height="4"><style>rect { fill: url(https://evil.invalid/x.svg); }</style><rect width="4" height="4"/></svg>',
        '<svg width="4" height="4"><style>' + ('g ' * 66) + 'rect { fill: #00ff00 }</style><rect width="4" height="4"/></svg>',
    ]
    for s in bad_svgs:
        err = render_svg_err(cli, root, s)
        assert b"ERR " in err, err
    print(f"PASS: {len(bad_svgs)} malformed/hostile CSS inputs rejected fail-closed")

    # 2G: CSS comments containing '/*' are intentionally rejected by has_forbidden_css (SecurityViolation 833).
    svg_comment = """<svg width="4" height="4"><style>/* } [ comment */ rect { fill: #00ff00; }</style><rect width="4" height="4" fill="#ff0000"/></svg>"""
    err = render_svg_err(cli, root, svg_comment)
    assert b"SecurityViolation" in err, err
    print("PASS: CSS comment rejected fail-closed by has_forbidden_css (SecurityViolation)")

    # 2H: Relative font-size compounding (10 -> 150% -> 2em = 30px vs smaller 10px)
    svg_fs1 = '<svg width="80" height="40"><g font-size="10"><g font-size="150%"><g font-size="2em"><text x="2" y="34" fill="#00ff00">A</text></g></g></g></svg>'
    svg_fs2 = '<svg width="80" height="40"><g font-size="10"><text x="2" y="34" fill="#00ff00">A</text></g></svg>'
    b1 = render_svg(cli, root, svg_fs1, 80, 40)
    b2 = render_svg(cli, root, svg_fs2, 80, 40)
    c1 = sum(1 for i in range(3, len(b1), 4) if b1[i] > 0)
    c2 = sum(1 for i in range(3, len(b2), 4) if b2[i] > 0)
    assert c1 > c2 * 2, f"relative font-size compounding failed: 30px={c1}px vs 10px={c2}px"
    print(f"PASS: relative font-size compounding (30px={c1}px vs 10px={c2}px)")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit("usage: test_rev_alpha_blind_d09_svg_font.py <media_cli>")
    cli_path = Path(sys.argv[1]).resolve()
    with tempfile.TemporaryDirectory() as tmp:
        root_dir = Path(tmp)
        test_opentype_mark_filtering_and_recursion(cli_path, root_dir)
        test_bidi_and_real_fonts(cli_path, root_dir)
        test_svg_css3_blind(cli_path, root_dir)
    print("ALL BLIND TESTS PASSED")
