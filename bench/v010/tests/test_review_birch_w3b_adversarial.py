"""Blind adversarial review tests for Wave 3B (PR #578, reviewer helium-birch).

Written strictly before reading updated packages/media/tests/test_w2d_d09.py or
packages/dataframe/src/lib.slime tests.
Placed under bench/v010/tests/ so zero packages/ slime.lock files are modified.
"""
from __future__ import annotations

import os
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile
import unittest
import zlib

ROOT = Path(__file__).resolve().parents[3]
SLIME_BIN = os.environ.get("SLIME_BIN") or str(
    ROOT / ".slime-local/targets/review-maple/release/slime"
)


def _chunk(tag: bytes, payload: bytes) -> bytes:
    pad = b"\x00" if (len(payload) & 1) else b""
    return tag + struct.pack("<I", len(payload)) + payload + pad


def _wrap_vp8_with_alph(
    vp8_payload: bytes,
    w: int,
    h: int,
    alph_chunks: list[bytes],
    *,
    has_alpha_flag: bool = True,
) -> bytes:
    flags = 0x10 if has_alpha_flag else 0x00
    vp8x = _chunk(
        b"VP8X",
        bytes([flags, 0, 0, 0])
        + struct.pack("<I", w - 1)[:3]
        + struct.pack("<I", h - 1)[:3],
    )
    body = b"WEBP" + vp8x + b"".join(_chunk(b"ALPH", a) for a in alph_chunks) + _chunk(b"VP8 ", vp8_payload)
    return b"RIFF" + struct.pack("<I", len(body)) + body


def _make_png_rgba(path: Path, w: int, h: int, px: bytes) -> None:
    def pchunk(tag: bytes, data: bytes) -> bytes:
        crc = zlib.crc32(tag + data) & 0xFFFFFFFF
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", crc)

    raw = bytearray()
    for y in range(h):
        raw.append(0)
        raw.extend(px[y * w * 4 : (y + 1) * w * 4])
    ihdr = struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0)
    idat = zlib.compress(bytes(raw), 9)
    path.write_bytes(b"\x89PNG\r\n\x1a\n" + pchunk(b"IHDR", ihdr) + pchunk(b"IDAT", idat) + pchunk(b"IEND", b""))


def _read_pam_rgba(path: Path) -> tuple[int, int, bytes]:
    raw = path.read_bytes()
    hdr_end = raw.index(b"ENDHDR\n") + len(b"ENDHDR\n")
    hdr = raw[:hdr_end].decode("ascii")
    w = h = 0
    for ln in hdr.splitlines():
        if ln.startswith("WIDTH "):
            w = int(ln.split()[1])
        elif ln.startswith("HEIGHT "):
            h = int(ln.split()[1])
    return w, h, raw[hdr_end:]


def _extract_vp8_payload(webp_bytes: bytes) -> bytes:
    pos = 12
    end = 8 + struct.unpack_from("<I", webp_bytes, 4)[0]
    while pos < end:
        tag = webp_bytes[pos : pos + 4]
        sz = struct.unpack_from("<I", webp_bytes, pos + 4)[0]
        body = webp_bytes[pos + 8 : pos + 8 + sz]
        if tag == b"VP8 ":
            return body
        pos += 8 + sz + (sz & 1)
    raise AssertionError("no VP8 chunk found")


class Wave3BReviewBirchAdversarial(unittest.TestCase):
    _media_bin: Path | None = None
    _tmp_build: tempfile.TemporaryDirectory[str] | None = None

    @classmethod
    def setUpClass(cls) -> None:
        if Path(SLIME_BIN).is_file():
            cls._tmp_build = tempfile.TemporaryDirectory(prefix="w3b-birch-media-")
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

    def _run_media(self, *args: str, cwd: Path) -> subprocess.CompletedProcess[str]:
        assert self._media_bin is not None
        env = os.environ.copy()
        env["SLIME_GRANT_FS_ROOT"] = str(cwd)
        return subprocess.run([str(self._media_bin), *args], cwd=cwd, env=env, capture_output=True, text=True)

    def test_d09_alph_vp8_real_cwebp_and_all_malformed_cases(self) -> None:
        if self._media_bin is None or not shutil.which("cwebp") or not shutil.which("dwebp"):
            self.skipTest("media CLI or cwebp/dwebp unavailable")
        with tempfile.TemporaryDirectory() as td:
            tdir = Path(td)
            w, h = 29, 23
            px = bytearray()
            for y in range(h):
                for x in range(w):
                    r = (x * 9 + y * 5) & 0xFF
                    g = (y * 11 + 30) & 0xFF
                    b = ((x ^ y) * 13 + 70) & 0xFF
                    a = 0 if (x == 0 and y == 0) else (255 if x == w - 1 else ((x * 17 + y * 7) & 0xFF))
                    px.extend([r, g, b, a])
            png_p = tdir / "alpha.png"
            webp_p = tdir / "alpha.webp"
            pam_p = tdir / "ref.pam"
            out_rgba = tdir / "got.rgba"
            _make_png_rgba(png_p, w, h, bytes(px))
            subprocess.run(["cwebp", "-quiet", "-q", "75", "-alpha_q", "100", str(png_p), "-o", str(webp_p)], check=True)
            subprocess.run(["dwebp", "-quiet", "-nofancy", "-pam", str(webp_p), "-o", str(pam_p)], check=True)
            rw, rh, ref = _read_pam_rgba(pam_p)
            self.assertEqual((rw, rh), (w, h))
            r_ok = self._run_media("webp-decode", "alpha.webp", "got.rgba", cwd=tdir)
            self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
            got = out_rgba.read_bytes()
            self.assertEqual(len(got), w * h * 4)
            max_a = max(abs(got[i * 4 + 3] - ref[i * 4 + 3]) for i in range(w * h))
            max_rgb = max(
                abs(got[i * 4 + c] - ref[i * 4 + c])
                for i in range(w * h)
                for c in range(3)
            )
            self.assertEqual(max_a, 0, f"alpha mismatch max_a={max_a}")
            self.assertLessEqual(max_rgb, 2, f"rgb mismatch max_rgb={max_rgb}")

            # Extract a real valid VP8 payload so all negative controls specifically hit ALPH validation!
            vp8 = _extract_vp8_payload(webp_p.read_bytes())
            n = w * h
            # Wrap-around raw gradient filter (filt=3) edge check: row 0 & col 0 + 0xFF wrap
            raw_grad = bytes([0x0C]) + bytes([(i * 19 + 250) & 0xFF for i in range(n)])
            (tdir / "wrap.webp").write_bytes(_wrap_vp8_with_alph(vp8, w, h, [raw_grad]))
            r_wrap = self._run_media("webp-decode", "wrap.webp", "wrap.rgba", cwd=tdir)
            self.assertEqual(r_wrap.returncode, 0, r_wrap.stdout + r_wrap.stderr)
            wrap_got = (tdir / "wrap.rgba").read_bytes()
            # Recompute expected filtered alpha independently
            exp_a = [0] * n
            for y in range(h):
                for x in range(w):
                    idx = y * w + x
                    raw_b = raw_grad[1 + idx]
                    if x == 0 and y == 0:
                        pred = 0
                    elif y == 0:
                        pred = exp_a[idx - 1]
                    elif x == 0:
                        pred = exp_a[idx - w]
                    else:
                        g_val = exp_a[idx - 1] + exp_a[idx - w] - exp_a[idx - w - 1]
                        pred = max(0, min(255, g_val))
                    exp_a[idx] = (raw_b + pred) & 0xFF
            for i in range(n):
                self.assertEqual(wrap_got[i * 4 + 3], exp_a[i], f"gradient edge mismatch at {i}")

            bad_cases = [
                ("empty_alph", [b""], True),
                ("reserved_bits", [bytes([0x40]) + b"\x00" * n], True),
                ("premul_gt1", [bytes([0x20]) + b"\x00" * n], True),
                ("comp_gt1", [bytes([0x02]) + b"\x00" * n], True),
                ("raw_short_1b", [bytes([0x00]) + b"\x00" * (n - 1)], True),
                ("comp1_hdr_only", [bytes([0x01])], True),
                ("comp1_bad_bits", [bytes([0x01, 0xFF, 0xFF])], True),
                ("dup_alph", [bytes([0x00]) + b"\x80" * n, bytes([0x00]) + b"\x80" * n], True),
                ("flag_without_alph", [], True),
            ]
            for name, alphs, flag in bad_cases:
                (tdir / f"{name}.webp").write_bytes(_wrap_vp8_with_alph(vp8, w, h, alphs, has_alpha_flag=flag))
                r = self._run_media("webp-decode", f"{name}.webp", f"{name}.rgba", cwd=tdir)
                self.assertNotEqual(r.returncode, 0, f"{name} MUST fail closed, got OK: {r.stdout}{r.stderr}")

            # ANMF containing orphan ALPH (no VP8 chunk) MUST fail closed
            vp8x_anim = _chunk(b"VP8X", bytes([0x12, 0, 0, 0]) + struct.pack("<I", w - 1)[:3] + struct.pack("<I", h - 1)[:3])
            anim = _chunk(b"ANIM", b"\x00" * 6)
            anmf_body = bytes([0, 0, 0, 0, 0, 0]) + struct.pack("<I", w - 1)[:3] + struct.pack("<I", h - 1)[:3] + bytes([10, 0, 0, 0]) + _chunk(b"ALPH", bytes([0x00]) + b"\x80" * n)
            orphan_body = b"WEBP" + vp8x_anim + anim + _chunk(b"ANMF", anmf_body)
            (tdir / "orphan_anmf.webp").write_bytes(b"RIFF" + struct.pack("<I", len(orphan_body)) + orphan_body)
            r_orph = self._run_media("webp-anim", "orphan_anmf.webp", "orphan.rgba", cwd=tdir)
            self.assertNotEqual(r_orph.returncode, 0, f"orphan ANMF ALPH must fail closed: {r_orph.stdout}{r_orph.stderr}")

    def test_y06_par_for_stress_sizes_ties_extremes_vm_and_jit(self) -> None:
        if not Path(SLIME_BIN).is_file():
            self.skipTest("SLIME_BIN missing")
        with tempfile.TemporaryDirectory(prefix="w3b-birch-df-") as td:
            pkg = Path(td)
            (pkg / "src").mkdir()
            (pkg / "slime.toml").write_text(
                f'[package]\nname = "w3b_birch_df"\nversion = "0.1.0"\nedition = "0.5"\n\n[dependencies]\ndataframe = {{ path = "{(ROOT / "packages/dataframe").as_posix()}" }}\n',
                encoding="utf-8",
            )
            (pkg / "src/main.slime").write_text(
                """use dataframe.{Column, DataFrame, FilterPred, AggSpec, filter_frame, group_by_agg, sort_frame_by_col, parallel_filter_i64_sum, parallel_filter_frame, parallel_group_sum_i64, parallel_sort_frame_by_col}

fn make_stress(n: usize) -> DataFrame {
    let mut id = Column.new_empty("id", .Int64)
    let mut grp = Column.new_empty("grp", .Utf8)
    let mut val = Column.new_empty("val", .Int64)
    let mut tag = Column.new_empty("tag", .Utf8)
    let mut i = 0usize
    while i < n {
        id.push_i64(i.to_i64())
        let m = i % 5usize
        if m == 0usize { grp.push_str("b") }
        else if m == 1usize { grp.push_str("a") }
        else if m == 2usize { grp.push_null() }
        else if m == 3usize { grp.push_str("c") }
        else { grp.push_str("a") }
        if i % 7usize == 0usize {
            val.push_null()
        } else if i % 11usize == 0usize {
            val.push_i64(-1000000000000i64)
        } else if i % 13usize == 0usize {
            val.push_i64(1000000000000i64)
        } else {
            val.push_i64(((i % 4usize).to_i64() - 1i64) * 10i64)
        }
        if i % 2usize == 0usize { tag.push_str("even") } else { tag.push_str("odd") }
        i += 1usize
    }
    DataFrame.from_columns([id, grp, val, tag]).unwrap()
}

fn check_size(n: usize) {
    let df = make_stress(n)
    let preds = [FilterPred.i64_cmp("val", .Ge, -10i64), FilterPred.str_cmp("tag", .Eq, "even")]
    let pf = parallel_filter_frame(df, preds.as_slice(), 3usize).unwrap()
    let sf = filter_frame(df, preds.as_slice()).unwrap()
    assert pf.rows == sf.rows && pf.cols.len() == sf.cols.len()
    let mut r = 0usize
    while r < pf.rows {
        assert pf.cols[0usize].i64_vals[r] == sf.cols[0usize].i64_vals[r]
        assert pf.cols[2usize].is_valid(r) == sf.cols[2usize].is_valid(r)
        if pf.cols[2usize].is_valid(r) {
            assert pf.cols[2usize].i64_vals[r] == sf.cols[2usize].i64_vals[r]
        }
        r += 1usize
    }
    let pg = parallel_group_sum_i64(df, "grp", "val", 3usize).unwrap()
    let sg = group_by_agg(df, ["grp"], [AggSpec { col: String.from("val"), kind: .Sum, alias: String.from("sum") }]).unwrap()
    assert pg.rows == sg.rows
    r = 0usize
    while r < pg.rows {
        assert pg.cols[0usize].is_valid(r) == sg.cols[0usize].is_valid(r)
        assert pg.cols[1usize].is_valid(r) == sg.cols[1usize].is_valid(r)
        if pg.cols[1usize].is_valid(r) {
            assert pg.cols[1usize].i64_vals[r] == sg.cols[1usize].i64_vals[r]
        }
        r += 1usize
    }
    for desc in [false, true] {
        let ps = parallel_sort_frame_by_col(df, "val", desc, 2usize).unwrap()
        let ss = sort_frame_by_col(df, "val", desc).unwrap()
        assert ps.rows == ss.rows
        r = 0usize
        while r < ps.rows {
            // Exact row ID check proves stability across duplicate keys AND NULLs-last!
            assert ps.cols[0usize].i64_vals[r] == ss.cols[0usize].i64_vals[r]
            r += 1usize
        }
    }
}

pub fn main() -> i32 {
    for n in [0usize, 1usize, 2usize, 3usize, 7usize, 8usize, 9usize, 15usize, 16usize, 17usize, 31usize, 32usize, 33usize, 63usize, 64usize, 65usize] {
        check_size(n)
    }
    // Check all-NULL column
    let mut id = Column.new_empty("id", .Int64)
    let mut v = Column.new_empty("val", .Int64)
    let mut i = 0usize
    while i < 9usize {
        id.push_i64(i.to_i64())
        v.push_null()
        i += 1usize
    }
    let ndf = DataFrame.from_columns([id, v]).unwrap()
    assert parallel_filter_i64_sum(ndf, "val", .Ge, -100i64, 2usize).unwrap() == 0i64
    let ns = parallel_sort_frame_by_col(ndf, "val", true, 2usize).unwrap()
    let mut r = 0usize
    while r < 9usize {
        assert ns.cols[0usize].i64_vals[r] == r.to_i64()
        r += 1usize
    }
    0i32
}
""",
                encoding="utf-8",
            )
            for backend in ("vm", "jit"):
                res = subprocess.run(
                    [SLIME_BIN, "run", str(pkg), "--backend", backend, "--no-record"],
                    capture_output=True,
                    text=True,
                )
                self.assertEqual(res.returncode, 0, f"backend={backend}:\n{res.stdout}{res.stderr}")


if __name__ == "__main__":
    unittest.main()
