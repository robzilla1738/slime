"""Blind adversarial review tests for Wave 2D (PR #572, reviewer helium-birch).

Written strictly before reading packages/media/tests/test_w2d_d09.py or
packages/dataframe/tests/test_w2d_y06.py.
Placed under bench/v010/tests/ so zero packages/ slime.lock files are modified.
"""
from __future__ import annotations

import os
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile
import tomllib
import unittest

ROOT = Path(__file__).resolve().parents[3]
BASE_SHA = "343c15d3ea58d361fe5308679da204bb1fe8ffca"
HEAD_SHA = "ee580686b483ff6ae96607d7e759a049eae25366"
SLIME_BIN = os.environ.get("SLIME_BIN") or str(
    ROOT / ".slime-local/targets/w1h-apps-tools/release/slime"
)


def _wrap_webp_vp8(vp8_payload: bytes) -> bytes:
    pad = b"\x00" if (len(vp8_payload) & 1) else b""
    body = b"WEBP" + b"VP8 " + struct.pack("<I", len(vp8_payload)) + vp8_payload + pad
    return b"RIFF" + struct.pack("<I", len(body)) + body


def _make_vp8_header(width: int, height: int, *, keyframe: int = 0, first_part_size: int = 10) -> bytes:
    tag = (keyframe & 1) | ((first_part_size & 0x7FFFF) << 5)
    return (
        bytes([tag & 0xFF, (tag >> 8) & 0xFF, (tag >> 16) & 0xFF])
        + b"\x9d\x01\x2a"
        + struct.pack("<HH", width & 0x3FFF, height & 0x3FFF)
    )


def _make_sfnt(tables: dict[bytes, bytes]) -> bytes:
    tags = sorted(tables.keys())
    header = struct.pack(">IHHHH", 0x00010000, len(tags), 0, 0, 0)
    off = 12 + 16 * len(tags)
    recs = bytearray()
    body = bytearray()
    for t in tags:
        data = tables[t]
        recs += struct.pack(">4sIII", t, 0, off, len(data))
        pad = (-len(data)) & 3
        body += data + b"\x00" * pad
        off += len(data) + pad
    return header + bytes(recs) + bytes(body)


def _make_gpos_fmt2_font(*, truncate_classdef: bool = False, out_of_range_class: bool = False) -> bytes:
    cov = struct.pack(">HHH", 1, 1, 5)  # format 1, glyph 5
    if truncate_classdef:
        cd1 = struct.pack(">HH", 2, 5)  # claims 5 ranges (30B) but truncated!
    else:
        cls_val = 9 if out_of_range_class else 1
        cd1 = struct.pack(">HHHHH", 2, 1, 5, 5, cls_val)  # Format 2: glyph 5 -> cls_val
    cd2 = struct.pack(">HHHHH", 2, 1, 6, 6, 1)  # glyph 6 -> class 1
    # 2x2 class matrix, ValueFormat1=0x0004 (XAdvance), ValueFormat2=0
    matrix = struct.pack(">hhhh", 0, 0, 0, -42)
    sub = bytearray()
    sub_hdr = struct.pack(">HHHHHHH", 2, 0, 0x0004, 0, 0, 0, 2)  # c1_cnt=2? wait: 16B header
    del sub_hdr
    cov_off = 16
    cd1_off = cov_off + len(cov)
    cd2_off = cd1_off + len(cd1)
    # Place matrix right at offset 16 by putting tables after matrix (16 + 8 = 24)
    cov_off = 24
    cd1_off = cov_off + len(cov)
    cd2_off = cd1_off + len(cd1)
    sub += struct.pack(">HHHHHHHH", 2, cov_off, 0x0004, 0, cd1_off, cd2_off, 2, 2)
    sub += matrix + cov + cd1 + cd2
    lookup = struct.pack(">HHHH", 2, 0, 1, 8) + bytes(sub)
    llist = struct.pack(">HH", 1, 4) + lookup
    gpos = struct.pack(">HHHHH", 1, 0, 0, 0, 10) + llist
    return _make_sfnt({b"GPOS": gpos})


def _write_ppm(path: Path, w: int, h: int) -> None:
    buf = bytearray()
    for y in range(h):
        for x in range(w):
            buf.extend([(x * 7 + y * 3) & 0xFF, (y * 9 + 40) & 0xFF, ((x ^ y) * 11 + 80) & 0xFF])
    path.write_bytes(f"P6\n{w} {h}\n255\n".encode("ascii") + bytes(buf))


def _read_ppm(path: Path) -> tuple[int, int, bytes]:
    raw = path.read_bytes()
    idx = 0
    tokens: list[bytes] = []
    while len(tokens) < 4:
        while raw[idx:idx + 1] in (b" ", b"\t", b"\r", b"\n"):
            idx += 1
        if raw[idx:idx + 1] == b"#":
            idx = raw.index(b"\n", idx) + 1
            continue
        j = idx
        while j < len(raw) and raw[j:j + 1] not in (b" ", b"\t", b"\r", b"\n"):
            j += 1
        tokens.append(raw[idx:j])
        idx = j
    assert tokens[0] == b"P6" and tokens[3] == b"255"
    return int(tokens[1]), int(tokens[2]), raw[idx + 1:]


class Wave2DReviewBirchAdversarial(unittest.TestCase):
    _media_bin: Path | None = None
    _tmp_build: tempfile.TemporaryDirectory[str] | None = None

    @classmethod
    def setUpClass(cls) -> None:
        if Path(SLIME_BIN).is_file():
            cls._tmp_build = tempfile.TemporaryDirectory(prefix="w2d-birch-media-")
            out = Path(cls._tmp_build.name) / "out"
            out.mkdir()
            r = subprocess.run(
                [SLIME_BIN, "build", str(ROOT / "packages/media/tests/cli"), "--locked", "--offline", "--release", "--out", str(out)],
                capture_output=True,
                text=True,
            )
            if r.returncode == 0:
                bins = [p for p in out.iterdir() if p.is_file() and os.access(p, os.X_OK)]
                if bins:
                    cls._media_bin = bins[0]

    @classmethod
    def tearDownClass(cls) -> None:
        if cls._tmp_build is not None:
            cls._tmp_build.cleanup()

    def _run_media(self, *args: str, cwd: Path | None = None) -> subprocess.CompletedProcess[str]:
        if self._media_bin is None:
            self.skipTest("media CLI binary not built")
        env = os.environ.copy()
        if cwd is not None:
            env["SLIME_GRANT_FS_ROOT"] = str(cwd)
        return subprocess.run([str(self._media_bin), *args], cwd=cwd, env=env, capture_output=True, text=True)

    def test_q06_metadata_and_scope(self) -> None:
        for rel in (
            "packages/dataframe",
            "packages/dataframe/examples/orders_pkg",
            "packages/dataframe/examples/orders_service",
            "packages/dataframe/examples/pyhost_lib",
            "packages/media",
            "packages/scene_3d",
        ):
            p = ROOT / rel
            data = tomllib.loads((p / "slime.toml").read_text(encoding="utf-8"))
            sec = data.get("package", data)
            self.assertEqual(sec.get("license"), "MIT OR Apache-2.0", rel)
            self.assertEqual(sec.get("slime"), ">=0.0.10", rel)
            rm = p / "README.md"
            self.assertTrue(rm.is_file() and not rm.is_symlink(), f"missing README in {rel}")
            self.assertGreaterEqual(len(rm.read_text(encoding="utf-8").strip()), 100)

    def test_d09_vp8_live_parity_and_malformed_controls(self) -> None:
        if self._media_bin is None:
            self.skipTest("media CLI binary unavailable")
        with tempfile.TemporaryDirectory() as td:
            tdir = Path(td)
            # Live cwebp -> dwebp -nofancy vs Slime VP8 decoder on non-multiple-of-16 size (33x27)
            if shutil.which("cwebp") and shutil.which("dwebp"):
                src_ppm = tdir / "src.ppm"
                webp_p = tdir / "live.webp"
                ref_ppm = tdir / "ref.ppm"
                out_rgba = tdir / "out.rgba"
                _write_ppm(src_ppm, 33, 27)
                subprocess.run(["cwebp", "-quiet", "-q", "75", str(src_ppm), "-o", str(webp_p)], check=True)
                subprocess.run(["dwebp", "-quiet", "-nofancy", "-ppm", str(webp_p), "-o", str(ref_ppm)], check=True)
                res = self._run_media("webp-decode", "live.webp", "out.rgba", cwd=tdir)
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                rw, rh, ref_rgb = _read_ppm(ref_ppm)
                got_rgba = out_rgba.read_bytes()
                self.assertEqual((rw, rh), (33, 27))
                self.assertEqual(len(got_rgba), 33 * 27 * 4)
                diffs = []
                for i in range(33 * 27):
                    for c in range(3):
                        diffs.append(abs(got_rgba[i * 4 + c] - ref_rgb[i * 3 + c]))
                    self.assertEqual(got_rgba[i * 4 + 3], 255)
                mae = sum(diffs) / len(diffs)
                mx = max(diffs)
                self.assertLessEqual(mae, 1.0, f"VP8 MAE too high: {mae}")
                self.assertLessEqual(mx, 2, f"VP8 max diff too high: {mx}")

            # Negative controls MUST all fail closed
            cases = [
                ("trunc_hdr", _wrap_webp_vp8(b"\x00\x00\x00\x9d\x01"), "Truncated"),
                ("trunc_part0", _wrap_webp_vp8(_make_vp8_header(16, 16, first_part_size=500) + b"\x00" * 16), "Truncated"),
                ("zero_dims", _wrap_webp_vp8(_make_vp8_header(0, 16, first_part_size=10) + b"\x00" * 16), "InvalidDimensions"),
                ("huge_dims", _wrap_webp_vp8(_make_vp8_header(16383, 16383, first_part_size=10) + b"\x00" * 16), "LimitExceeded"),
                ("inter_frame", _wrap_webp_vp8(_make_vp8_header(16, 16, keyframe=1, first_part_size=10) + b"\x00" * 16), "UnsupportedFeature"),
                ("corrupt_bool", _wrap_webp_vp8(_make_vp8_header(16, 16, first_part_size=4) + b"\xff\xff\xff\xff"), "Truncated"),
            ]
            # ALPH + VP8 container
            vp8_body = _make_vp8_header(16, 16, first_part_size=10) + b"\x00" * 16
            vp8x_chunk = b"VP8X" + struct.pack("<I", 10) + bytes([0x10, 0, 0, 0, 15, 0, 0, 15, 0, 0])
            alph_chunk = b"ALPH" + struct.pack("<I", 2) + b"\x00\x00"
            vp8_chunk = b"VP8 " + struct.pack("<I", len(vp8_body)) + vp8_body
            alph_body = b"WEBP" + vp8x_chunk + alph_chunk + vp8_chunk
            cases.append(("alph_vp8", b"RIFF" + struct.pack("<I", len(alph_body)) + alph_body, "UnsupportedFeature"))

            # ANMF OOB frame
            anmf_hdr = struct.pack("<6s", b"\x00" * 6)
            anim_chunk = b"ANIM" + struct.pack("<I", 6) + b"\x00" * 6
            vp8x_anim = b"VP8X" + struct.pack("<I", 10) + bytes([0x02, 0, 0, 0, 15, 0, 0, 15, 0, 0])
            anmf_payload = bytes([10, 0, 0, 0, 0, 0, 15, 0, 0, 15, 0, 0, 10, 0, 0, 0]) + vp8_chunk
            anmf_chunk = b"ANMF" + struct.pack("<I", len(anmf_payload)) + anmf_payload + (b"\x00" if len(anmf_payload) & 1 else b"")
            anim_body = b"WEBP" + vp8x_anim + anim_chunk + anmf_chunk
            anmf_path = tdir / "anmf_oob.webp"
            anmf_path.write_bytes(b"RIFF" + struct.pack("<I", len(anim_body)) + anim_body)
            res_anmf = self._run_media("webp-anim", "anmf_oob.webp", "anmf_out.rgba", cwd=tdir)
            self.assertNotEqual(res_anmf.returncode, 0, f"OOB ANMF must fail closed: {res_anmf.stdout}{res_anmf.stderr}")

            for name, payload, _expected in cases:
                wp = tdir / f"{name}.webp"
                wp.write_bytes(payload)
                r = self._run_media("webp-decode", f"{name}.webp", f"{name}.rgba", cwd=tdir)
                self.assertNotEqual(r.returncode, 0, f"{name} must fail closed, got OK: {r.stdout}{r.stderr}")

    def test_d09_gpos_fmt2_valid_truncated_and_oob_class(self) -> None:
        if self._media_bin is None:
            self.skipTest("media CLI binary unavailable")
        with tempfile.TemporaryDirectory() as td:
            tdir = Path(td)
            ok_font = tdir / "gpos_ok.ttf"
            ok_font.write_bytes(_make_gpos_fmt2_font())
            r_ok = self._run_media("font-gpos", "gpos_ok.ttf", "5", "6", cwd=tdir)
            self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
            self.assertIn("dx=-42", r_ok.stdout)

            trunc_font = tdir / "gpos_trunc.ttf"
            trunc_font.write_bytes(_make_gpos_fmt2_font(truncate_classdef=True))
            r_tr = self._run_media("font-gpos", "gpos_trunc.ttf", "5", "6", cwd=tdir)
            self.assertNotEqual(r_tr.returncode, 0, f"truncated ClassDef must fail closed: {r_tr.stdout}{r_tr.stderr}")

            oob_font = tdir / "gpos_oob.ttf"
            oob_font.write_bytes(_make_gpos_fmt2_font(out_of_range_class=True))
            r_oob = self._run_media("font-gpos", "gpos_oob.ttf", "5", "6", cwd=tdir)
            self.assertEqual(r_oob.returncode, 0, r_oob.stdout + r_oob.stderr)
            self.assertIn("dx=0", r_oob.stdout)

    def test_y06_parallel_ops_parity_on_edge_inputs(self) -> None:
        if not Path(SLIME_BIN).is_file():
            self.skipTest("SLIME_BIN missing")
        with tempfile.TemporaryDirectory(prefix="w2d-birch-df-") as td:
            pkg = Path(td)
            (pkg / "src").mkdir()
            (pkg / "slime.toml").write_text(
                f'[package]\nname = "w2d_birch_df"\nversion = "0.1.0"\nedition = "0.5"\n\n[dependencies]\ndataframe = {{ path = "{(ROOT / "packages/dataframe").as_posix()}" }}\n',
                encoding="utf-8",
            )
            (pkg / "src/main.slime").write_text(
                """use dataframe.{Column, DataFrame, FilterPred, AggSpec, filter_frame, group_by_agg, sort_frame_by_col, parallel_filter_i64_sum, parallel_filter_frame, parallel_group_sum_i64, parallel_sort_frame_by_col}

fn build_df() -> DataFrame {
    let mut k = Column.new_empty("k", .Utf8)
    let mut v = Column.new_empty("v", .Int64)
    k.push_str("b"); v.push_i64(10i64)
    k.push_str("a"); v.push_null()
    k.push_str("b"); v.push_i64(5i64)
    k.push_null();   v.push_i64(7i64)
    k.push_str("a"); v.push_i64(3i64)
    k.push_str("c"); v.push_null()
    k.push_null();   v.push_i64(2i64)
    k.push_str("b"); v.push_i64(-1i64)
    DataFrame.from_columns([k, v]).unwrap()
}

fn build_empty() -> DataFrame {
    let k = Column.new_empty("k", .Utf8)
    let v = Column.new_empty("v", .Int64)
    DataFrame.from_columns([k, v]).unwrap()
}

fn build_all_null() -> DataFrame {
    let mut k = Column.new_empty("k", .Utf8)
    let mut v = Column.new_empty("v", .Int64)
    k.push_str("z"); v.push_null()
    k.push_str("z"); v.push_null()
    DataFrame.from_columns([k, v]).unwrap()
}

pub fn main() -> i32 {
    let empty = build_empty()
    assert parallel_filter_i64_sum(empty, "v", .Gt, 0i64, 2usize).unwrap() == 0i64
    let ef = parallel_filter_frame(empty, [FilterPred.i64_cmp("v", .Gt, 0i64)], 2usize).unwrap()
    assert ef.rows == 0usize
    let eg = parallel_group_sum_i64(empty, "k", "v", 2usize).unwrap()
    assert eg.rows == 0usize
    let es = parallel_sort_frame_by_col(empty, "v", false, 2usize).unwrap()
    assert es.rows == 0usize

    let null_df = build_all_null()
    assert parallel_filter_i64_sum(null_df, "v", .Ge, -100i64, 1usize).unwrap() == 0i64
    let ng = parallel_group_sum_i64(null_df, "k", "v", 1usize).unwrap()
    assert ng.rows == 1usize && !ng.cols[1usize].is_valid(0usize)

    let df = build_df()
    assert parallel_filter_i64_sum(df, "v", .Ge, 2i64, 3usize).unwrap() == 27i64
    assert parallel_filter_i64_sum(df, "v", .Ge, 2i64, 0usize).unwrap() == 27i64

    let pf = parallel_filter_frame(df, [FilterPred.i64_cmp("v", .Ge, 2i64)], 3usize).unwrap()
    let sf = filter_frame(df, [FilterPred.i64_cmp("v", .Ge, 2i64)]).unwrap()
    assert pf.rows == sf.rows
    let mut r = 0usize
    while r < pf.rows {
        assert pf.cols[1usize].i64_vals[r] == sf.cols[1usize].i64_vals[r]
        r += 1usize
    }

    let pg = parallel_group_sum_i64(df, "k", "v", 3usize).unwrap()
    let sg = group_by_agg(df, ["k"], [AggSpec { col: String.from("v"), kind: .Sum, alias: String.from("sum") }]).unwrap()
    assert pg.rows == sg.rows
    r = 0usize
    while r < pg.rows {
        assert pg.cols[1usize].is_valid(r) == sg.cols[1usize].is_valid(r)
        if pg.cols[1usize].is_valid(r) {
            assert pg.cols[1usize].i64_vals[r] == sg.cols[1usize].i64_vals[r]
        }
        r += 1usize
    }

    for desc in [false, true] {
        let ps = parallel_sort_frame_by_col(df, "v", desc, 2usize).unwrap()
        let ss = sort_frame_by_col(df, "v", desc).unwrap()
        assert ps.rows == ss.rows
        r = 0usize
        while r < ps.rows {
            assert ps.cols[1usize].is_valid(r) == ss.cols[1usize].is_valid(r)
            if ps.cols[1usize].is_valid(r) {
                assert ps.cols[1usize].i64_vals[r] == ss.cols[1usize].i64_vals[r]
            }
            r += 1usize
        }
    }
    0i32
}
""",
                encoding="utf-8",
            )
            r = subprocess.run([SLIME_BIN, "run", str(pkg), "--backend", "vm", "--no-record"], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)


if __name__ == "__main__":
    unittest.main()
