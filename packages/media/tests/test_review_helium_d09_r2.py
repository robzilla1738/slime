#!/usr/bin/env python3
"""Independent round-2 adversarial checks for D09 media rework (dcaaab62)."""

from __future__ import annotations

import pathlib
import struct
import subprocess
import sys
import tempfile

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import test_review_helium_d09 as r  # noqa: E402


def _parse_gids(stdout: str) -> list[int]:
    parts = stdout.strip().split()
    assert parts and parts[0] == "OK", f"unexpected layout output: {stdout!r}"
    return [int(p.split(":")[0]) for p in parts[2:]]


def _parse_hb_gids(stdout: str) -> list[int]:
    text = stdout.strip().strip("[]")
    out: list[int] = []
    for item in text.split("|"):
        name = item.split("=")[0]
        assert name.startswith("gid"), f"unexpected hb-shape item: {item!r}"
        out.append(int(name[3:]))
    return out


def _patch_mp4_add_entry2(data: bytes, patch_fn, split_at_sample: int = 2) -> bytes:
    u32 = lambda b, o: struct.unpack_from(">I", b, o)[0]
    stsd_path = [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsd"]
    stsc_path = [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsc"]
    stco_path = [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stco"]
    stsz_path = [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsz"]
    s_off = r.find_box_path(data, stsd_path)[0]
    ver_flags = data[s_off + 8 : s_off + 12]
    e1_start = s_off + 16
    e1_size = u32(data, e1_start)
    e1 = data[e1_start : e1_start + e1_size]
    e2 = patch_fn(e1)
    sz_off = r.find_box_path(data, stsz_path)[0]
    uni = u32(data, sz_off + 12)
    ns = u32(data, sz_off + 16)
    sizes = [uni] * ns if uni else [u32(data, sz_off + 20 + 4 * i) for i in range(ns)]
    co_off = r.find_box_path(data, stco_path)[0]
    c0 = u32(data, co_off + 16)
    c1 = c0 + sum(sizes[: split_at_sample - 1])
    out = r.rebuild_box(data, stsd_path, lambda _b: ver_flags + struct.pack(">I", 2) + e1 + e2)
    out = r.rebuild_box(
        out,
        stsc_path,
        lambda _b: struct.pack(
            ">IIIIIIII", 0, 2, 1, split_at_sample - 1, 1, 2, ns - (split_at_sample - 1), 2
        ),
    )
    out = r.rebuild_box(out, stco_path, lambda _b: struct.pack(">IIII", 0, 2, c0, c1))
    delta = len(out) - len(data)
    m_off = r.find_box_path(data, [b"moov"])[0]
    d_off = r.find_box_path(data, [b"mdat"])[0]
    if m_off < d_off and delta:
        out = r.rebuild_box(out, stco_path, lambda _b: struct.pack(">IIII", 0, 2, c0 + delta, c1 + delta))
    return out


def main() -> int:
    if len(sys.argv) != 2:
        print(f"usage: {sys.argv[0]} <media_cli>", file=sys.stderr)
        return 2
    cli = sys.argv[1]
    failures: list[str] = []

    def check(name: str, fn) -> None:
        try:
            fn()
            print(f"  [PASS] {name}")
        except Exception as exc:
            print(f"  [FAIL] {name}: {exc}")
            failures.append(f"{name}: {exc}")

    with tempfile.TemporaryDirectory() as td:
        root = pathlib.Path(td)

        def svg_px(name: str, svg: str, x: int, y: int, w: int = 16) -> tuple[int, int, int, int]:
            sf = root / f"{name}.svg"
            of = root / f"{name}.raw"
            sf.write_text(svg)
            res = r.run_cli(cli, root, ["svg-render", sf.name, of.name])
            assert res.returncode == 0, f"rc={res.returncode} err={res.stderr.decode()}"
            raw = of.read_bytes()
            off = (y * w + x) * 4
            return tuple(raw[off : off + 4])  # type: ignore[return-value]

        def test_svg_non_self_closing_use() -> None:
            svg = """<svg width="16" height="16">
              <defs><g id="box" class="outer"><rect class="inner" x="0" y="0" width="6" height="6"/></g></defs>
              <style>
                g.wrap g.outer rect.inner { fill: #00ff00; }
                svg rect.after { fill: #0000ff; }
              </style>
              <g class="wrap"><use href="#box"></use></g>
              <rect class="after" x="8" y="0" width="6" height="6"/>
            </svg>"""
            assert svg_px("use_pair", svg, 2, 2) == (0, 255, 0, 255)
            assert svg_px("use_pair", svg, 10, 2) == (0, 0, 255, 255)

        def test_svg_inherited_current_color() -> None:
            svg = """<svg width="16" height="16">
              <g style="color:#ff0000; fill:currentColor">
                <rect x="0" y="0" width="8" height="8" style="color:#0000ff"/>
              </g>
            </svg>"""
            assert svg_px("inh_cc", svg, 2, 2) == (255, 0, 0, 255)

        def test_svg_stylesheet_current_color_important() -> None:
            svg = """<svg width="16" height="16">
              <style>.x { fill: currentColor; }</style>
              <rect class="x" x="0" y="0" width="8" height="8" style="color:#00ff00; color:#0000ff !important"/>
            </svg>"""
            assert svg_px("ss_cc", svg, 2, 2) == (0, 0, 255, 255)

        def assert_ctx5_matches_hb(name: str, lookups: list[tuple[int, bytes]], text: str, expected: list[int]) -> None:
            fp = root / f"{name}.otf"
            fp.write_bytes(r._build_gsub_font(lookups, [(b"liga", [len(lookups) - 1])], 120))
            hb = subprocess.run(["hb-shape", "--features=liga", str(fp), text], check=True, capture_output=True, text=True)
            sl = r.run_cli(cli, root, ["font-layout", fp.name, text])
            assert sl.returncode == 0, sl.stderr.decode()
            want = _parse_hb_gids(hb.stdout)
            got = _parse_gids(sl.stdout.decode())
            assert want == expected, f"harfbuzz mismatch: hb={want} expected={expected}"
            assert got == want, f"got={got} want={want}"

        def test_gsub_ctx5_multi_record_semantics() -> None:
            # Per OpenType GSUB 5/6 & HarfBuzz, sequenceIndex is relative to pos in the
            # modified glyph sequence (no cumulative shift added to target) and bounded
            # by the modified matched-input length.
            cases = [
                (
                    "abcd_seq2",
                    [(4, r._sub_liga(1, [2], 20)), (1, struct.pack(">HHHHH", 2, 10, 2, 21, 22) + r._cov1([3, 4])), (5, r._sub_ctx5_fmt3([[1], [2], [3], [4]], [(0, 0), (2, 1)]))],
                    "ABCD",
                    [20, 3, 22],
                ),
                (
                    "abc_seq1",
                    [(4, r._sub_liga(1, [2], 20)), (1, struct.pack(">HHHHH", 2, 10, 2, 23, 21) + r._cov1([2, 3])), (5, r._sub_ctx5_fmt3([[1], [2], [3]], [(0, 0), (1, 1)]))],
                    "ABC",
                    [20, 21],
                ),
                (
                    "abcd_bounded",
                    [(4, r._sub_liga(1, [2], 20)), (1, struct.pack(">HHHHH", 2, 10, 2, 21, 99) + r._cov1([3, 4])), (5, r._sub_ctx5_fmt3([[1], [2], [3]], [(0, 0), (2, 1)]))],
                    "ABCD",
                    [20, 3, 4],
                ),
                (
                    "dabc_unsorted",
                    [(4, r._sub_liga(2, [3], 20)), (1, struct.pack(">HHHHH", 2, 10, 2, 88, 99) + r._cov1([1, 4])), (5, r._sub_ctx5_fmt3([[1], [2], [3]], [(1, 0), (0, 1)]))],
                    "DABC",
                    [4, 88, 20],
                ),
                (
                    "abc_mult_seq2",
                    [(2, r._sub_multiple(1, [10, 11])), (1, struct.pack(">HHHHH", 2, 10, 2, 22, 23) + r._cov1([2, 3])), (5, r._sub_ctx5_fmt3([[1], [2], [3]], [(0, 0), (2, 1)]))],
                    "ABC",
                    [10, 11, 22, 3],
                ),
            ]
            errs: list[str] = []
            for cname, lks, text, exp in cases:
                try:
                    assert_ctx5_matches_hb(cname, lks, text, exp)
                except Exception as exc:
                    errs.append(f"{cname}: {exc}")
            assert not errs, "; ".join(errs)

        def test_h264_non_idr_sps_switch_rejected() -> None:
            base = root / "h264_base.mp4"
            subprocess.run(
                [
                    "ffmpeg", "-y", "-loglevel", "error",
                    "-f", "lavfi", "-i", "color=c=red:s=64x64:d=0.4:r=10",
                    "-c:v", "libx264", "-profile:v", "baseline", "-pix_fmt", "yuv420p",
                    "-g", "10", "-bf", "0", "-f", "mp4", str(base),
                ],
                check=True,
            )

            def patch_sps1(e1: bytes) -> bytes:
                idx = e1.find(b"avcC")
                assert idx >= 4
                bsize = struct.unpack_from(">I", e1, idx - 4)[0]
                body = r.patch_avcc_sps_id(e1[idx + 4 : idx - 4 + bsize], 1)
                return e1[: idx - 4] + r.box(b"avcC", body) + e1[idx - 4 + bsize :]

            bad = root / "h264_p_switch.mp4"
            bad.write_bytes(_patch_mp4_add_entry2(base.read_bytes(), patch_sps1, split_at_sample=2))
            res = r.run_cli(cli, root, ["mp4-h264", bad.name, "p.yuv"])
            err = res.stderr.decode().strip()
            assert res.returncode != 0 and "code=1447" in err, f"rc={res.returncode} err={err!r}"

        def test_av1_multi_stsd_av1c_mismatch_and_control() -> None:
            base = root / "av1_base.mp4"
            subprocess.run(
                [
                    "ffmpeg", "-y", "-loglevel", "error",
                    "-f", "lavfi", "-i", "color=c=blue:s=16x16:d=0.4:r=10",
                    "-c:v", "libsvtav1", "-g", "10", "-pix_fmt", "yuv420p", "-f", "mp4", str(base),
                ],
                check=True,
            )
            raw = base.read_bytes()
            ctrl = root / "av1_ctrl.mp4"
            ctrl.write_bytes(_patch_mp4_add_entry2(raw, lambda e: e, split_at_sample=2))
            ok = r.run_cli(cli, root, ["mp4-av1", ctrl.name, "ac.yuv"])
            assert ok.returncode == 0, ok.stderr.decode()

            def patch_byte1(e1: bytes) -> bytes:
                idx = e1.find(b"av1C")
                assert idx >= 4
                b = bytearray(e1)
                b[idx + 5] ^= 1
                return bytes(b)

            bad = root / "av1_mismatch.mp4"
            bad.write_bytes(_patch_mp4_add_entry2(raw, patch_byte1, split_at_sample=2))
            res = r.run_cli(cli, root, ["mp4-av1", bad.name, "ab.yuv"])
            err = res.stderr.decode().strip()
            assert res.returncode != 0 and "code=1767" in err, f"rc={res.returncode} err={err!r}"

        check("svg: non-self-closing <use> preserves ancestors and sibling", test_svg_non_self_closing_use)
        check("svg: inherited currentColor stays parent computed color", test_svg_inherited_current_color)
        check("svg: stylesheet fill:currentColor sees !important inline color", test_svg_stylesheet_current_color_important)
        check("font: GSUB Type 5 multi-record sequenceIndex matches HarfBuzz (5 cases)", test_gsub_ctx5_multi_record_semantics)
        check("mp4: h264 non-IDR sps_id switch rejected (1447)", test_h264_non_idr_sps_switch_rejected)
        check("mp4: av1 multi-stsd av1C mismatch rejected (1767) and control passes", test_av1_multi_stsd_av1c_mismatch_and_control)

    print(f"\n=== SUMMARY: {len(failures)} failure(s) ===")
    return 1 if failures else 0


if __name__ == "__main__":
    raise SystemExit(main())
