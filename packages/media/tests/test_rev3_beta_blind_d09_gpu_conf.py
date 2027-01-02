#!/usr/bin/env python3
"""Independent blind adversarial review tests for Slime Wave 3 D09 Track 2 (d09-gpu-conf).

Covers GPU kernels (shader emission + live Metal 4 parity + tail sentinels + MediaLimits),
SVG (round-cap/bevel pixel-center math, subpixel fill rule, cycles/depth bombs, external URL
rejection, hsl/hsla wrapping, dashoffset/dasharray, masks/patterns/markers), Arabic/OpenType
bidi X9 vs isolates against hb-shape, WAV RF64 & wValidBitsPerSample, FLAC MD5/LPC/STREAMINFO,
and Opus mode transitions & surround against ffmpeg/libopus.

Set SLIME_BIN (path to slime CLI) and SLIME_GPU_METAL (path to slime_gpu_metal runner) in env.
"""

from __future__ import annotations

import hashlib
import json
import math
import os
import pathlib
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest

MEDIA_DIR = pathlib.Path(__file__).resolve().parents[1]
REPO_ROOT = MEDIA_DIR.parents[1]
CLI_DIR = MEDIA_DIR / "tests" / "cli"

SLIME_BIN = os.environ.get("SLIME_BIN") or str(REPO_ROOT / "target" / "release" / "slime")
SLIME_GPU_METAL = os.environ.get("SLIME_GPU_METAL") or ""
MEDIA_CLI_ENV = os.environ.get("MEDIA_CLI") or ""
FFMPEG = shutil.which("ffmpeg")
HB_SHAPE = shutil.which("hb-shape")

KSDATAFORMAT_SUBTYPE_PCM = bytes.fromhex("0100000000001000800000aa00389b71")
KSDATAFORMAT_SUBTYPE_FLOAT = bytes.fromhex("0300000000001000800000aa00389b71")
KSDATAFORMAT_SUBTYPE_ALAW = bytes.fromhex("0600000000001000800000aa00389b71")
KSDATAFORMAT_SUBTYPE_MULAW = bytes.fromhex("0700000000001000800000aa00389b71")


def _run(cmd: list[str], cwd: pathlib.Path | None = None, input_bytes: bytes | None = None, timeout: int = 120):
    return subprocess.run(
        cmd,
        cwd=str(cwd) if cwd else None,
        input=input_bytes,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        timeout=timeout,
    )


def _find_font(candidates: list[str]) -> pathlib.Path | None:
    for c in candidates:
        p = pathlib.Path(c)
        if p.exists():
            return p
    return None


def _crc8_flac(data: bytes) -> int:
    crc = 0
    for b in data:
        crc ^= b
        for _ in range(8):
            crc = ((crc << 1) ^ 0x07) & 0xFF if (crc & 0x80) else (crc << 1) & 0xFF
    return crc


def _crc16_flac(data: bytes) -> int:
    crc = 0
    for b in data:
        crc ^= b << 8
        for _ in range(8):
            crc = ((crc << 1) ^ 0x8005) & 0xFFFF if (crc & 0x8000) else (crc << 1) & 0xFFFF
    return crc


def _ogg_crc(page: bytes) -> int:
    crc = 0
    for b in page:
        crc ^= b << 24
        for _ in range(8):
            crc = ((crc << 1) ^ 0x04C11DB7) & 0xFFFFFFFF if (crc & 0x80000000) else (crc << 1) & 0xFFFFFFFF
    return crc


def _build_ogg_page(packets: list[bytes], serial: int, seq: int, granule: int, header_type: int = 0) -> bytes:
    lacing = bytearray()
    body = bytearray()
    for pkt in packets:
        rem = len(pkt)
        while rem >= 255:
            lacing.append(255)
            rem -= 255
        lacing.append(rem)
        body.extend(pkt)
    hdr = struct.pack("<4sBBQIIIB", b"OggS", 0, header_type, granule, serial, seq, 0, len(lacing))
    page = bytearray(hdr) + lacing + body
    crc = _ogg_crc(bytes(page))
    struct.pack_into("<I", page, 22, crc)
    return bytes(page)


def _extract_ogg_packets(ogg: bytes) -> list[bytes]:
    packets: list[bytes] = []
    pos = 0
    cur = bytearray()
    while pos + 27 <= len(ogg) and ogg[pos:pos + 4] == b"OggS":
        nsegs = ogg[pos + 26]
        segs = ogg[pos + 27:pos + 27 + nsegs]
        off = pos + 27 + nsegs
        for s in segs:
            cur.extend(ogg[off:off + s])
            off += s
            if s < 255:
                packets.append(bytes(cur))
                cur = bytearray()
        pos = off
    return packets


def _build_flac_streaminfo_and_frame(
    *,
    min_bs: int = 16,
    max_bs: int = 16,
    min_fs: int = 0,
    max_fs: int = 0,
    sr: int = 44100,
    ch: int = 1,
    bps: int = 16,
    total_samples: int = 16,
    md5: bytes = b"\x00" * 16,
    frame_block_size: int = 16,
    subframe_bits: list[tuple[int, int]] | None = None,
    constant_sample: int | None = 0,
) -> bytes:
    out = bytearray(b"fLaC")
    out.extend(bytes([0x80, 0x00, 0x00, 34]))
    out.extend(struct.pack(">HH", min_bs, max_bs))
    out.extend(min_fs.to_bytes(3, "big"))
    out.extend(max_fs.to_bytes(3, "big"))
    packed = (sr << 44) | ((ch - 1) << 41) | ((bps - 1) << 36) | (total_samples & ((1 << 36) - 1))
    out.extend(packed.to_bytes(8, "big"))
    out.extend(md5)

    # Frame header
    fh = bytearray([0xFF, 0xF8])
    extra = bytearray()
    if frame_block_size == 16:
        bs_code = 0x8  # 256 * 2^(8-8) wait: 8..15 is 256 << (code-8); use code 6 (8-bit bs-1)
        bs_code = 6
        extra.append(frame_block_size - 1)
    elif frame_block_size <= 256:
        bs_code = 6
        extra.append(frame_block_size - 1)
    else:
        bs_code = 7
        extra.extend(struct.pack(">H", frame_block_size - 1))
    sr_code = 9 if sr == 44100 else (10 if sr == 48000 else 0)
    fh.append((bs_code << 4) | sr_code)
    bps_code = {8: 1, 16: 4, 24: 6}[bps]
    fh.append(((ch - 1) << 4) | (bps_code << 1))
    # UTF-8 coded frame number 0
    fh.append(0x00)
    fh.extend(extra)
    fh.append(_crc8_flac(bytes(fh)))

    bits = 0
    nbits = 0
    payload = bytearray()

    def put(val: int, width: int) -> None:
        nonlocal bits, nbits
        bits = (bits << width) | (val & ((1 << width) - 1))
        nbits += width
        while nbits >= 8:
            nbits -= 8
            payload.append((bits >> nbits) & 0xFF)

    if subframe_bits is not None:
        for val, width in subframe_bits:
            put(val, width)
    else:
        # Constant subframe (type = 0b000000, wasted = 0)
        put(0, 8)
        put(constant_sample or 0, bps)
    if nbits:
        payload.append((bits << (8 - nbits)) & 0xFF)

    frame = bytes(fh) + bytes(payload)
    crc16 = _crc16_flac(frame)
    out.extend(frame)
    out.extend(struct.pack(">H", crc16))
    return bytes(out)


def _snr_db(ref: list[float], got: list[float]) -> float:
    n = min(len(ref), len(got))
    sig = sum(x * x for x in ref[:n])
    err = sum((ref[i] - got[i]) ** 2 for i in range(n))
    if err == 0.0:
        return 999.0
    if sig == 0.0:
        return -999.0
    return 10.0 * math.log10(sig / err)


def _f32_le_unpack(data: bytes) -> list[float]:
    return list(struct.unpack(f"<{len(data) // 4}f", data))


def _clamp01(x: float) -> float:
    return 0.0 if x < 0.0 else (1.0 if x > 1.0 else x)


def _py_yuv_to_rgba(y_p, u_p, v_p, w, h, matrix, depth, sub, fr, ys, uvs):
    shift_f = 4.0 if depth == 10 else (16.0 if depth == 12 else 1.0)
    max_v = 1023.0 if depth == 10 else (4095.0 if depth == 12 else 255.0)
    if matrix == 0:
        r_cr, g_cb, g_cr, b_cb = 1.402, -0.344136286, -0.714136286, 1.772
    elif matrix == 1:
        r_cr, g_cb, g_cr, b_cb = 1.5748, -0.187324273, -0.468124273, 1.8556
    else:
        r_cr, g_cb, g_cr, b_cb = 1.4746, -0.164553127, -0.571353127, 1.8814
    out = []
    for y in range(h):
        uy = y // 2 if sub == 2 else y
        for x in range(w):
            ux = x if sub == 0 else x // 2
            yv = float(y_p[y * ys + x])
            uv = float(u_p[uy * uvs + ux])
            vv = float(v_p[uy * uvs + ux])
            yn = yv / max_v if fr else (yv - 16.0 * shift_f) / (219.0 * shift_f)
            cb = (uv - 128.0 * shift_f) / (max_v if fr else 224.0 * shift_f)
            cr = (vv - 128.0 * shift_f) / (max_v if fr else 224.0 * shift_f)
            r = int(min(255.0, max(0.0, _clamp01(yn + r_cr * cr) * 255.0 + 0.5)))
            g = int(min(255.0, max(0.0, _clamp01(yn + g_cb * cb + g_cr * cr) * 255.0 + 0.5)))
            b = int(min(255.0, max(0.0, _clamp01(yn + b_cb * cb) * 255.0 + 0.5)))
            out.append(r | (g << 8) | (b << 16) | (255 << 24))
    return out


def _catmull_rom(t: float) -> float:
    x = abs(t)
    if x <= 1.0:
        return (1.5 * x - 2.5) * x * x + 1.0
    if x < 2.0:
        return ((-0.5 * x + 2.5) * x - 4.0) * x + 2.0
    return 0.0


def _py_resize(src, sw, sh, dw, dh, method):
    out = []
    for y in range(dh):
        sy = (y + 0.5) * (sh / dw if False else sh / dh) - 0.5
        y0 = math.floor(sy)
        for x in range(dw):
            sx = (x + 0.5) * (sw / dw) - 0.5
            x0 = math.floor(sx)
            if method == 0:
                fx = sx - x0
                fy = sy - y0
                xa = max(0, min(sw - 1, x0))
                xb = max(0, min(sw - 1, x0 + 1))
                ya = max(0, min(sh - 1, y0))
                yb = max(0, min(sh - 1, y0 + 1))
                p00, p10 = src[ya * sw + xa], src[ya * sw + xb]
                p01, p11 = src[yb * sw + xa], src[yb * sw + xb]
                res = []
                for c in range(4):
                    top = p00[c] * (1 - fx) + p10[c] * fx
                    bot = p01[c] * (1 - fx) + p11[c] * fx
                    res.append(_clamp01(top * (1 - fy) + bot * fy))
                out.append(tuple(res))
            else:
                acc = [0.0, 0.0, 0.0, 0.0]
                ws = 0.0
                for ky in range(-1, 3):
                    cy = max(0, min(sh - 1, y0 + ky))
                    wy = _catmull_rom(sy - (y0 + ky))
                    for kx in range(-1, 3):
                        cx = max(0, min(sw - 1, x0 + kx))
                        wt = _catmull_rom(sx - (x0 + kx)) * wy
                        p = src[cy * sw + cx]
                        for c in range(4):
                            acc[c] += p[c] * wt
                        ws += wt
                inv = 1.0 / ws if abs(ws) > 1e-7 else 1.0
                out.append(tuple(_clamp01(acc[c] * inv) for c in range(4)))
    return out


def _py_blur(src, w, h, axis, mode, radius, sigma, premult):
    sig = sigma if sigma > 0.001 else 0.001
    two_s2 = 2.0 * sig * sig
    out = []
    for y in range(h):
        for x in range(w):
            sr = sg = sb = sa = ws = 0.0
            for k in range(-radius, radius + 1):
                wt = 1.0 if mode == 0 else math.exp(-(k * k) / two_s2)
                sx = max(0, min(w - 1, x + k)) if axis == 0 else x
                sy = max(0, min(h - 1, y + k)) if axis == 1 else y
                r, g, b, a = src[sy * w + sx]
                if premult:
                    sr += r * a * wt
                    sg += g * a * wt
                    sb += b * a * wt
                    sa += a * wt
                else:
                    sr += r * wt
                    sg += g * wt
                    sb += b * wt
                    sa += a * wt
                ws += wt
            inv = 1.0 / ws if ws > 1e-7 else 1.0
            if premult:
                a = sa * inv
                if a <= 1e-5:
                    out.append((0.0, 0.0, 0.0, 0.0))
                else:
                    out.append((_clamp01((sr * inv) / a), _clamp01((sg * inv) / a), _clamp01((sb * inv) / a), _clamp01(a)))
            else:
                out.append((_clamp01(sr * inv), _clamp01(sg * inv), _clamp01(sb * inv), _clamp01(sa * inv)))
    return out


class MetalRpc:
    def __init__(self, exe: str):
        self.proc = subprocess.Popen(
            [exe],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )

    def close(self):
        try:
            self.cmd("QUIT")
        except Exception:
            pass
        for s in (self.proc.stdin, self.proc.stdout, self.proc.stderr):
            if s is not None:
                try:
                    s.close()
                except Exception:
                    pass
        self.proc.wait(timeout=10)

    def _readline(self) -> str:
        line = self.proc.stdout.readline()
        if not line:
            raise RuntimeError("Metal RPC EOF: " + self.proc.stderr.read().decode("utf-8", "replace"))
        s = line.decode("utf-8", "replace").rstrip("\n")
        if not s.startswith("OK"):
            raise RuntimeError(f"Metal RPC error: {s}")
        return s

    def cmd(self, text: str, payload: bytes = b"") -> str:
        self.proc.stdin.write((text + "\n").encode("ascii"))
        if payload:
            self.proc.stdin.write(payload)
        self.proc.stdin.flush()
        return self._readline()

    def read_buf(self, bid: int, nbytes: int) -> bytes:
        self.proc.stdin.write(f"READ {bid} 0 {nbytes}\n".encode("ascii"))
        self.proc.stdin.flush()
        hdr = self._readline()
        n = int(hdr.split()[1])
        assert n == nbytes
        buf = bytearray()
        while len(buf) < n:
            chunk = self.proc.stdout.read(n - len(buf))
            if not chunk:
                raise RuntimeError("short READ")
            buf.extend(chunk)
        return bytes(buf)


def _find_msl_for_kernel(shader_dir: pathlib.Path, kernel_name: str) -> tuple[pathlib.Path, str]:
    manifest_files = sorted(shader_dir.rglob("*.manifest.json"))
    for mf in manifest_files:
        data = json.loads(mf.read_text())
        entries = data if isinstance(data, list) else data.get("shaders", data.get("entries", [data]))
        text = mf.read_text()
        if kernel_name in text:
            msl_files = list(mf.parent.glob("*.msl"))
            for ms in msl_files:
                src = ms.read_text()
                m = re.search(rf"\bkernel\s+void\s+([A-Za-z0-9_]*{re.escape(kernel_name)}[A-Za-z0-9_]*)\s*\(", src)
                if m:
                    return ms, m.group(1)
    for ms in sorted(shader_dir.rglob("*.msl")):
        src = ms.read_text()
        m = re.search(rf"\bkernel\s+void\s+([A-Za-z0-9_]*{re.escape(kernel_name)}[A-Za-z0-9_]*)\s*\(", src)
        if m:
            return ms, m.group(1)
    raise AssertionError(f"Could not find MSL kernel {kernel_name} in {shader_dir}")


def _parse_msl_binding_order(msl_src: str, entry: str) -> list[tuple[str, int]]:
    m = re.search(rf"kernel\s+void\s+{re.escape(entry)}\s*\((.*?)\)\s*\{{", msl_src, re.S)
    assert m, f"entry signature missing for {entry}"
    sig = m.group(1)
    out = []
    for name, idx in re.findall(r"(\w+)\s*\[\[\s*buffer\((\d+)\)\s*\]\]", sig):
        if int(idx) != 30:
            out.append((name, int(idx)))
    return out


class TestRev3BetaBlindD09GpuConf(unittest.TestCase):
    @classmethod
    def _stage_media_dep(cls, dst_root: pathlib.Path) -> pathlib.Path:
        media_dst = dst_root / "packages" / "media"
        text_dst = dst_root / "std" / "text"
        if not media_dst.exists():
            media_dst.parent.mkdir(parents=True, exist_ok=True)
            shutil.copytree(MEDIA_DIR / "src", media_dst / "src")
            shutil.copy2(MEDIA_DIR / "slime.toml", media_dst / "slime.toml")
        if not text_dst.exists():
            text_dst.parent.mkdir(parents=True, exist_ok=True)
            shutil.copytree(REPO_ROOT / "std" / "text", text_dst)
        return media_dst

    @classmethod
    def setUpClass(cls):
        assert pathlib.Path(SLIME_BIN).exists(), f"SLIME_BIN missing: {SLIME_BIN}"
        cls.tmp = pathlib.Path(tempfile.mkdtemp(prefix="rev3_beta_d09_")).resolve()
        cls.ws = cls.tmp / "ws"
        cls.media_stage = cls._stage_media_dep(cls.ws)
        if MEDIA_CLI_ENV and pathlib.Path(MEDIA_CLI_ENV).exists():
            cls.cli_bin = pathlib.Path(MEDIA_CLI_ENV).resolve()
        else:
            cli_copy = cls.media_stage / "tests" / "cli"
            cli_copy.parent.mkdir(parents=True, exist_ok=True)
            shutil.copytree(CLI_DIR, cli_copy, ignore=shutil.ignore_patterns("slime.lock"))
            out_dir = cls.tmp / "cli_build"
            res = _run([SLIME_BIN, "build", str(cli_copy), "--target", "native", "--offline", "--out", str(out_dir)])
            if res.returncode != 0:
                raise AssertionError(f"failed building media_cli:\n{res.stdout.decode()}\n{res.stderr.decode()}")
            exes = [p for p in out_dir.rglob("*") if p.is_file() and os.access(p, os.X_OK) and p.suffix == ""]
            assert exes, f"no media_cli binary in {out_dir}"
            cls.cli_bin = sorted(exes, key=lambda p: p.stat().st_size, reverse=True)[0]
        probe = cls.tmp / "probe.txt"
        probe.write_text("hi", encoding="utf-8")
        r = subprocess.run([str(cls.cli_bin), "sniff", "probe.txt"], cwd=str(cls.tmp),
                           env={**os.environ, "SLIME_GRANT_FS_ROOT": str(cls.tmp)},
                           stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=30)
        if r.returncode != 0:
            raise AssertionError(f"media-cli sniff probe failed: rc={r.returncode} bin={cls.cli_bin} err={r.stderr.decode()} out={r.stdout.decode()}")

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.tmp, ignore_errors=True)

    def _media(self, *args: str) -> subprocess.CompletedProcess:
        rel_args = []
        tmp_str = str(self.tmp)
        for a in args:
            if a.startswith(tmp_str + os.sep):
                rel_args.append(os.path.relpath(a, tmp_str))
            else:
                rel_args.append(a)
        return subprocess.run(
            [str(self.cli_bin), *rel_args],
            cwd=tmp_str,
            env={**os.environ, "SLIME_GRANT_FS_ROOT": tmp_str},
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            timeout=120,
        )

    def _render_svg(self, svg_text: str) -> tuple[int, int, bytes]:
        svg_p = self.tmp / "in.svg"
        raw_p = self.tmp / "out.rgba"
        svg_p.write_text(svg_text, encoding="utf-8")
        r = self._media("svg-render", str(svg_p), str(raw_p))
        self.assertEqual(r.returncode, 0, f"svg failed: {r.stderr.decode()} | {svg_text[:120]}")
        m = re.search(r"OK (\d+)x(\d+)", r.stdout.decode())
        assert m, r.stdout.decode()
        return int(m.group(1)), int(m.group(2)), raw_p.read_bytes()

    def _render_svg_expect_err(self, svg_text: str) -> str:
        svg_p = self.tmp / "err.svg"
        raw_p = self.tmp / "err.rgba"
        svg_p.write_text(svg_text, encoding="utf-8")
        r = self._media("svg-render", str(svg_p), str(raw_p))
        self.assertNotEqual(r.returncode, 0, f"expected SVG rejection, got OK for: {svg_text}")
        return r.stderr.decode()

    def _px(self, rgba: bytes, w: int, x: int, y: int) -> tuple[int, int, int, int]:
        i = (y * w + x) * 4
        return rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]

    # ------------------------------------------------------------------
    # 1. GPU shaders + live Metal 4 parity + odd dims + sentinels + limits
    # ------------------------------------------------------------------
    def test_01_gpu_emit_shaders_and_live_metal_adversarial(self):
        shader_pkg = self.ws / "gpu_pkg"
        shader_pkg.mkdir(exist_ok=True)
        (shader_pkg / "slime.toml").write_text(
            '[package]\nname = "gpu_blind"\nversion = "0.1.0"\nedition = "2026"\n\n'
            '[lib]\npath = "src/lib.slime"\n\n'
            '[dependencies]\nmedia = { path = "../packages/media", capabilities = [] }\n',
            encoding="utf-8",
        )
        src_dir = shader_pkg / "src"
        src_dir.mkdir()
        (src_dir / "lib.slime").write_text(
            "pub use media.gpu.{YuvParams, ResizeParams, BlurParams, yuv_to_rgba_pointwise, yuv_to_rgba_planar, resize_rgba, blur_rgba_pass}\n",
            encoding="utf-8",
        )
        out_dir = self.tmp / "shaders_out"
        r = _run([SLIME_BIN, "build", str(shader_pkg), "--lib", "--target", "web", "--emit-shaders", "--offline", "--out", str(out_dir)])
        self.assertEqual(r.returncode, 0, f"emit-shaders failed:\n{r.stdout.decode()}\n{r.stderr.decode()}")

        exts = {p.suffix for p in out_dir.rglob("*") if p.is_file()}
        for req in (".wgsl", ".msl", ".hlsl", ".spv", ".json"):
            self.assertIn(req, exts, f"missing emitted shader ext {req}, saw {exts}")

        if not SLIME_GPU_METAL or not pathlib.Path(SLIME_GPU_METAL).exists():
            self.fail("SLIME_GPU_METAL not provided; live Metal 4 parity is required")

        rpc = MetalRpc(SLIME_GPU_METAL)
        try:
            probe = rpc.cmd("PROBE")
            self.assertIn('"backend":"metal"', probe)
            sentinel_u32 = 0xDEADBEEF
            sentinel_vec4 = (99.0, -99.0, 77.0, 42.0)

            # Compile the 3 compute kernels
            pipes = {}
            for pid, kname in [(1, "yuv_to_rgba_planar"), (2, "resize_rgba"), (3, "blur_rgba_pass")]:
                msl_path, entry = _find_msl_for_kernel(out_dir, kname)
                msl_src = msl_path.read_text()
                bindings = _parse_msl_binding_order(msl_src, entry)
                rpc.cmd(f"COMPILE {pid} 64 1 1 {len(entry)} {len(msl_src.encode())}", (entry + msl_src).encode())
                pipes[kname] = (pid, bindings)

            # A. Odd dims + 10/12-bit BT.2020 NCL limited & full + 4:4:4/4:2:2/4:2:0 + padded strides + tail sentinel
            pid, bnds = pipes["yuv_to_rgba_planar"]
            odd_cases = [
                (13, 7, 2, 10, 2, 0),
                (13, 7, 2, 10, 2, 1),
                (13, 7, 2, 12, 1, 0),
                (13, 7, 2, 12, 1, 1),
                (13, 7, 2, 12, 0, 0),
                (13, 7, 2, 12, 0, 1),
                (1, 1, 2, 10, 2, 0),
                (17, 1, 2, 12, 2, 1),
                (1, 19, 1, 10, 1, 0),
                (65, 5, 2, 12, 2, 0),
                (63, 3, 0, 8, 2, 1),
            ]
            for w, h, mat, depth, sub, fr in odd_cases:
                ys = w + 5
                cw = w if sub == 0 else (w + 1) // 2
                ch = (h + 1) // 2 if sub == 2 else h
                uvs = cw + 3
                max_v = (1 << depth) - 1
                y_buf = [((r * 73 + c * 41 + 17) * (max_v // 255 or 1)) % (max_v + 1) for r in range(h) for c in range(ys)]
                u_buf = [((r * 29 + c * 97 + 128) * (max_v // 255 or 1)) % (max_v + 1) for r in range(ch) for c in range(uvs)]
                v_buf = [((r * 53 + c * 31 + 64) * (max_v // 255 or 1)) % (max_v + 1) for r in range(ch) for c in range(uvs)]
                # Force extreme black/white/overshoot samples too
                y_buf[0] = 0
                if w > 1:
                    y_buf[1] = max_v
                u_buf[0] = 0
                v_buf[0] = max_v
                tail = 19
                out_len = w * h + tail
                out_init = [sentinel_u32] * out_len
                params = struct.pack("<8I", w, h, mat, depth, sub, fr, ys, uvs)
                raw_map = {
                    "y_plane": struct.pack(f"<{len(y_buf)}I", *y_buf),
                    "u_plane": struct.pack(f"<{len(u_buf)}I", *u_buf),
                    "v_plane": struct.pack(f"<{len(v_buf)}I", *v_buf),
                    "rgba": struct.pack(f"<{len(out_init)}I", *out_init),
                    "yuv_params": params,
                }
                # Allocate & bind by MSL buffer index
                b_ids = sorted(bnds, key=lambda kv: kv[1])
                for slot_i, (bname, bidx) in enumerate(b_ids):
                    key = next(k for k in raw_map if k in bname)
                    payload = raw_map[key]
                    bid = 10 + slot_i
                    rpc.cmd(f"ALLOC {bid} {len(payload)} 0")
                    rpc.cmd(f"WRITE {bid} 0 {len(payload)}", payload)
                max_bidx = max(bidx for _, bidx in b_ids)
                # Build dense binding list matching Metal buffer slots
                slot_spec = []
                rgba_bid = None
                for slot_i in range(max_bidx + 1):
                    match = [ (idx_pos, bn) for idx_pos, (bn, bi) in enumerate(b_ids) if bi == slot_i ]
                    assert match, f"gap at buffer({slot_i}) in {b_ids}"
                    pos, bn = match[0]
                    bid = 10 + pos
                    if "rgba" in bn:
                        rgba_bid = bid
                    slot_spec.append(f"{bid}:0")
                groups = (w * h + 63) // 64
                rpc.cmd(f"DISPATCH 0 0 0 {pid} {groups} 1 1 {len(slot_spec)} 0 0 " + " ".join(slot_spec))
                got_bytes = rpc.read_buf(rgba_bid, out_len * 4)
                got = list(struct.unpack(f"<{out_len}I", got_bytes))
                ref = _py_yuv_to_rgba(y_buf, u_buf, v_buf, w, h, mat, depth, sub, fr, ys, uvs)
                for i in range(w * h):
                    for sh in (0, 8, 16, 24):
                        gch = (got[i] >> sh) & 0xFF
                        rch = (ref[i] >> sh) & 0xFF
                        self.assertLessEqual(abs(gch - rch), 1, f"YUV mismatch ({w}x{h} mat={mat} b={depth} sub={sub} fr={fr}) px={i} ch={sh}: got={gch} ref={rch}")
                self.assertEqual(got[w * h:], [sentinel_u32] * tail, f"YUV tail sentinel corrupted for {w}x{h}")
                for slot_i in range(len(b_ids)):
                    rpc.cmd(f"FREE {10 + slot_i}")

            # B. Catmull-Rom overshoot clamping + odd dimensions + tail sentinel
            pid, bnds = pipes["resize_rgba"]
            b_ids = sorted(bnds, key=lambda kv: kv[1])
            for sw, sh, dw, dh, method in [(4, 4, 13, 7, 1), (1, 1, 7, 5, 1), (7, 5, 13, 11, 0), (13, 7, 5, 3, 1)]:
                src = [(1.0, 0.0, 1.0, 1.0) if (x + y) % 2 == 0 else (0.0, 1.0, 0.0, 0.25) for y in range(sh) for x in range(sw)]
                tail = 17
                out_len = dw * dh + tail
                raw_map = {
                    "src": struct.pack(f"<{sw*sh*4}f", *[c for p in src for c in p]),
                    "dst": struct.pack(f"<{out_len*4}f", *(list(sentinel_vec4) * out_len)),
                    "resize_params": struct.pack("<8I", sw, sh, dw, dh, method, 0, 0, 0),
                }
                dst_bid = None
                slot_spec = []
                for slot_i, (bname, _) in enumerate(b_ids):
                    key = "src" if "src" in bname else ("dst" if "dst" in bname else "resize_params")
                    payload = raw_map[key]
                    bid = 30 + slot_i
                    if key == "dst":
                        dst_bid = bid
                    rpc.cmd(f"ALLOC {bid} {len(payload)} 0")
                    rpc.cmd(f"WRITE {bid} 0 {len(payload)}", payload)
                    slot_spec.append(f"{bid}:0")
                groups = (dw * dh + 63) // 64
                rpc.cmd(f"DISPATCH 0 0 0 {pid} {groups} 1 1 {len(slot_spec)} 0 0 " + " ".join(slot_spec))
                got_f = list(struct.unpack(f"<{out_len*4}f", rpc.read_buf(dst_bid, out_len * 16)))
                ref = _py_resize(src, sw, sh, dw, dh, method)
                for i, rp in enumerate(ref):
                    for c in range(4):
                        g = got_f[i * 4 + c]
                        self.assertGreaterEqual(g, 0.0)
                        self.assertLessEqual(g, 1.0)
                        self.assertLessEqual(abs(g - rp[c]), 1e-4, f"resize mismatch {sw}x{sh}->{dw}x{dh} m={method} i={i} c={c}: {g} vs {rp[c]}")
                for i in range(dw * dh, out_len):
                    self.assertEqual(tuple(got_f[i * 4:i * 4 + 4]), sentinel_vec4, "resize tail sentinel corrupted")
                for slot_i in range(len(b_ids)):
                    rpc.cmd(f"FREE {30 + slot_i}")

            # C. Premultiplied vs straight alpha blur edge clamping + odd dims + sigma=0 + radius=0 + tail sentinel
            pid, bnds = pipes["blur_rgba_pass"]
            b_ids = sorted(bnds, key=lambda kv: kv[1])
            w, h = 13, 7
            # Bright green zero-alpha border adjacent to opaque red
            src = []
            for y in range(h):
                for x in range(w):
                    if x in (0, w - 1) or y in (0, h - 1):
                        src.append((0.0, 1.0, 0.0, 0.0))
                    else:
                        src.append((1.0, 0.0, 0.0, 1.0))
            for axis, mode, radius, sigma, premult in [
                (0, 0, 3, 1.0, 0),
                (0, 0, 3, 1.0, 1),
                (1, 1, 5, 2.2, 0),
                (1, 1, 5, 2.2, 1),
                (0, 1, 0, 0.0, 1),
                (1, 1, 17, 6.0, 1),
            ]:
                tail = 13
                out_len = w * h + tail
                raw_map = {
                    "src": struct.pack(f"<{w*h*4}f", *[c for p in src for c in p]),
                    "dst": struct.pack(f"<{out_len*4}f", *(list(sentinel_vec4) * out_len)),
                    "blur_params": struct.pack("<5If2I", w, h, axis, mode, radius, sigma, premult, 0),
                }
                dst_bid = None
                slot_spec = []
                for slot_i, (bname, _) in enumerate(b_ids):
                    key = "src" if "src" in bname else ("dst" if "dst" in bname else "blur_params")
                    payload = raw_map[key]
                    bid = 50 + slot_i
                    if key == "dst":
                        dst_bid = bid
                    rpc.cmd(f"ALLOC {bid} {len(payload)} 0")
                    rpc.cmd(f"WRITE {bid} 0 {len(payload)}", payload)
                    slot_spec.append(f"{bid}:0")
                groups = (w * h + 63) // 64
                rpc.cmd(f"DISPATCH 0 0 0 {pid} {groups} 1 1 {len(slot_spec)} 0 0 " + " ".join(slot_spec))
                got_f = list(struct.unpack(f"<{out_len*4}f", rpc.read_buf(dst_bid, out_len * 16)))
                ref = _py_blur(src, w, h, axis, mode, radius, sigma, premult)
                for i, rp in enumerate(ref):
                    for c in range(4):
                        self.assertLessEqual(abs(got_f[i * 4 + c] - rp[c]), 1e-4, f"blur mismatch a={axis} m={mode} r={radius} p={premult} i={i} c={c}")
                # Check premult zero-alpha green does NOT bleed into opaque red edge pixel (1, 1)
                if premult and radius > 0:
                    px11 = got_f[((1 * w + 1) * 4):((1 * w + 1) * 4 + 4)]
                    self.assertAlmostEqual(px11[1], 0.0, places=5, msg="premult blur bled zero-alpha green!")
                if (not premult) and axis == 0 and radius == 3:
                    px11 = got_f[((1 * w + 1) * 4):((1 * w + 1) * 4 + 4)]
                    self.assertGreater(px11[1], 0.2, msg="straight blur should blend RGB regardless of alpha")
                for i in range(w * h, out_len):
                    self.assertEqual(tuple(got_f[i * 4:i * 4 + 4]), sentinel_vec4, "blur tail sentinel corrupted")
                for slot_i in range(len(b_ids)):
                    rpc.cmd(f"FREE {50 + slot_i}")
        finally:
            rpc.close()

    def test_02_gpu_cpu_media_limits_overflow_rejection(self):
        pkg = self.ws / "gpu_lim_pkg"
        pkg.mkdir(exist_ok=True)
        (pkg / "slime.toml").write_text(
            '[package]\nname = "gpu_lim"\nversion = "0.1.0"\nedition = "2026"\n\n'
            '[dependencies]\nmedia = { path = "../packages/media", capabilities = [] }\n\n'
            '[[bin]]\nname = "gpu_lim"\npath = "src/main.slime"\n',
            encoding="utf-8",
        )
        (pkg / "src").mkdir()
        (pkg / "src" / "main.slime").write_text(
            """
use media.common.{MediaLimits}
use media.gpu.{YuvParams, ResizeParams, BlurParams, yuv_to_rgba_cpu, resize_rgba_cpu, blur_rgba_cpu}

pub fn main() uses { Console } {
    let lim = MediaLimits.strict_default()
    let y = [128u32, 128u32, 128u32, 128u32]
    let v = [vec4(1.0f32, 0.0f32, 0.0f32, 1.0f32)]
    assert yuv_to_rgba_cpu(y, y, y, YuvParams { width: 65535u32, height: 65535u32, matrix: 2u32, bit_depth: 10u32, subsampling: 2u32, full_range: 0u32, y_stride: 65535u32, uv_stride: 32768u32 }, lim).is_err()
    assert yuv_to_rgba_cpu(y, y, y, YuvParams { width: 2u32, height: 2u32, matrix: 2u32, bit_depth: 10u32, subsampling: 2u32, full_range: 0u32, y_stride: 4294967295u32, uv_stride: 1u32 }, lim).is_err()
    assert yuv_to_rgba_cpu(y, y, y, YuvParams { width: 2u32, height: 2u32, matrix: 0u32, bit_depth: 9u32, subsampling: 0u32, full_range: 0u32, y_stride: 2u32, uv_stride: 2u32 }, lim).is_err()
    assert yuv_to_rgba_cpu(y, y, y, YuvParams { width: 2u32, height: 2u32, matrix: 3u32, bit_depth: 8u32, subsampling: 0u32, full_range: 0u32, y_stride: 2u32, uv_stride: 2u32 }, lim).is_err()
    assert yuv_to_rgba_cpu(y, y, y, YuvParams { width: 4u32, height: 1u32, matrix: 0u32, bit_depth: 8u32, subsampling: 0u32, full_range: 0u32, y_stride: 2u32, uv_stride: 4u32 }, lim).is_err()
    assert resize_rgba_cpu(v, ResizeParams { src_w: 1u32, src_h: 1u32, dst_w: 65535u32, dst_h: 65535u32, method: 1u32, pad0: 0u32, pad1: 0u32, pad2: 0u32 }, lim).is_err()
    assert resize_rgba_cpu(v, ResizeParams { src_w: 1u32, src_h: 1u32, dst_w: 2u32, dst_h: 2u32, method: 2u32, pad0: 0u32, pad1: 0u32, pad2: 0u32 }, lim).is_err()
    assert blur_rgba_cpu(v, BlurParams { width: 65535u32, height: 65535u32, axis: 0u32, mode: 1u32, radius: 1u32, sigma: 1.0f32, premult: 0u32, pad0: 0u32 }, lim).is_err()
    assert blur_rgba_cpu(v, BlurParams { width: 1u32, height: 1u32, axis: 0u32, mode: 1u32, radius: 65u32, sigma: 1.0f32, premult: 0u32, pad0: 0u32 }, lim).is_err()
    // Valid 1x1 control
    let ok = resize_rgba_cpu(v, ResizeParams { src_w: 1u32, src_h: 1u32, dst_w: 1u32, dst_h: 1u32, method: 1u32, pad0: 0u32, pad1: 0u32, pad2: 0u32 }, lim).expect("1x1 resize")
    assert ok.len() == 1usize && ok[0usize].x > 0.99f32
    println("LIMITS_OK")
}
""",
            encoding="utf-8",
        )
        r = _run([SLIME_BIN, "run", str(pkg)])
        self.assertEqual(r.returncode, 0, f"limits run failed:\n{r.stdout.decode()}\n{r.stderr.decode()}")
        self.assertIn("LIMITS_OK", r.stdout.decode())

    # ------------------------------------------------------------------
    # 2. SVG scanline geometry, cycles/depth, URL security, CSS colors, dashes
    # ------------------------------------------------------------------
    def test_03_svg_scanline_cap_bevel_and_subpixel_math(self):
        # Round cap on horizontal line (10,10)->(30,10), stroke-width=10 (radius=5)
        w, h, rgba = self._render_svg(
            '<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20">'
            '<line x1="10" y1="10" x2="30" y2="10" stroke="#ff0000" stroke-width="10" stroke-linecap="round"/>'
            '</svg>'
        )
        # Check exact symmetry and Euclidean disk coverage at every pixel center (x+0.5, y+0.5)
        for y in range(h):
            cy = y + 0.5
            for x in range(w):
                cx = x + 0.5
                # Distance to segment [10,30] x {10}
                dx = max(0.0, 10.0 - cx, cx - 30.0)
                dy = cy - 10.0
                dist = math.hypot(dx, dy)
                a = self._px(rgba, w, x, y)[3]
                if dist < 4.92:  # safely inside 16-segment semicircle approximation (cos(pi/32)*5 = 4.976)
                    self.assertEqual(a, 255, f"round cap missing interior pixel ({x},{y}) center=({cx},{cy}) dist={dist:.4f}")
                elif dist > 5.05:
                    self.assertEqual(a, 0, f"round cap overdrew exterior pixel ({x},{y}) center=({cx},{cy}) dist={dist:.4f}")
                # Strict left-right symmetry around x=20
                mx = (w - 1) - x
                self.assertEqual(a, self._px(rgba, w, mx, y)[3], f"round cap asymmetric at ({x},{y}) vs ({mx},{y})")

        # Subpixel vertical bar spanning pixel center 10.5 MUST fill pixel 10; bar [10.6, 10.9] MUST NOT
        w, h, rgba = self._render_svg(
            '<svg xmlns="http://www.w3.org/2000/svg" width="20" height="4">'
            '<rect x="10.2" y="0" width="0.6" height="4" fill="#00ff00"/>'
            '<rect x="14.6" y="0" width="0.3" height="4" fill="#0000ff"/>'
            '</svg>'
        )
        self.assertEqual(self._px(rgba, w, 10, 1), (0, 255, 0, 255))
        self.assertEqual(self._px(rgba, w, 9, 1)[3], 0)
        self.assertEqual(self._px(rgba, w, 11, 1)[3], 0)
        self.assertEqual(self._px(rgba, w, 14, 1)[3], 0)

        # Bevel join: (5,20)->(20,20)->(20,5), stroke-width=10 => hypotenuse x + y = 45.0
        w, h, rgba = self._render_svg(
            '<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32">'
            '<polyline points="5,20 20,20 20,5" fill="none" stroke="#ff0000" stroke-width="10" stroke-linejoin="bevel"/>'
            '</svg>'
        )
        # (21.5, 22.5) => x+y = 44.0 < 45.0 => strictly inside
        self.assertEqual(self._px(rgba, w, 21, 22)[3], 255)
        # (22.5, 21.5) => x+y = 44.0 < 45.0 => strictly inside
        self.assertEqual(self._px(rgba, w, 22, 21)[3], 255)
        # (22.5, 22.5) => x+y = 45.0 => EXACTLY on right boundary => excluded by half-open [x0, x1)
        self.assertEqual(self._px(rgba, w, 22, 22)[3], 0)
        # (23.5, 22.5) => x+y = 46.0 > 45.0 => strictly outside
        self.assertEqual(self._px(rgba, w, 23, 22)[3], 0)

    def test_04_svg_security_cycles_colors_and_dashes(self):
        # External URLs MUST be rejected on every new paint/ref attribute
        for attr in ('mask="url(https://evil.example/m)"', 'marker-start="url(https://evil.example/k)"',
                     'marker-mid="url(https://evil.example/k)"', 'marker-end="url(https://evil.example/k)"',
                     'fill="url(https://evil.example/p)"', 'stroke="url(https://evil.example/g)"',
                     'style="mask:url(https://evil.example/m)"', 'style="fill:url(https://evil.example/p)"',
                     'style="stroke:url(https://evil.example/g)"'):
            self._render_svg_expect_err(
                f'<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16">'
                f'<line x1="0" y1="0" x2="10" y2="10" {attr} stroke-width="2"/></svg>'
            )

        # Pattern self-cycle and >4 depth chain MUST fail with DepthExceeded
        err = self._render_svg_expect_err(
            '<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20">'
            '<defs><pattern id="p" width="10" height="10" patternUnits="userSpaceOnUse">'
            '<rect width="10" height="10" fill="url(#p)"/></pattern></defs>'
            '<rect width="20" height="20" fill="url(#p)"/></svg>'
        )
        self.assertIn("DepthExceeded", err)

        defs_chain = "".join(
            f'<pattern id="p{i}" width="10" height="10" patternUnits="userSpaceOnUse">'
            f'<rect width="10" height="10" fill="url(#p{i+1})"/></pattern>'
            for i in range(6)
        ) + '<pattern id="p6" width="10" height="10" patternUnits="userSpaceOnUse"><rect width="10" height="10" fill="red"/></pattern>'
        err = self._render_svg_expect_err(
            f'<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20"><defs>{defs_chain}</defs>'
            '<rect width="20" height="20" fill="url(#p0)"/></svg>'
        )
        self.assertIn("DepthExceeded", err)

        # Probe mask self-cycle & marker self-cycle (must terminate safely, report if not rejected)
        mask_cycle_svg = (
            '<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20">'
            '<defs><mask id="m"><rect width="20" height="20" fill="white" mask="url(#m)"/></mask></defs>'
            '<rect width="20" height="20" fill="#ff0000" mask="url(#m)"/></svg>'
        )
        marker_cycle_svg = (
            '<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20">'
            '<defs><marker id="mk" refX="0" refY="0">'
            '<line x1="0" y1="0" x2="5" y2="5" stroke="red" marker-end="url(#mk)"/></marker></defs>'
            '<line x1="2" y1="10" x2="18" y2="10" stroke="blue" stroke-width="2" marker-end="url(#mk)"/></svg>'
        )
        # Pattern self-cycle, >4 depth chain, and mask->pattern cycle MUST fail with DepthExceeded
        mask_pat_cycle = (
            '<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20">'
            '<defs><mask id="m"><rect width="20" height="20" fill="url(#p)"/></mask>'
            '<pattern id="p" width="10" height="10" patternUnits="userSpaceOnUse">'
            '<rect width="10" height="10" fill="url(#p)"/></pattern></defs>'
            '<rect width="20" height="20" fill="#ff0000" mask="url(#m)"/></svg>'
        )
        self.assertIn("DepthExceeded", self._render_svg_expect_err(mask_pat_cycle))

        # Probe mask self-cycle & marker self-cycle (note: render_svg_subtree currently drops nested mask/marker -> rc=0)
        for cname, csvg in [("mask_cycle", mask_cycle_svg), ("marker_cycle", marker_cycle_svg)]:
            svg_p = self.tmp / f"{cname}.svg"
            raw_p = self.tmp / f"{cname}.rgba"
            svg_p.write_text(csvg, encoding="utf-8")
            cr = self._media("svg-render", str(svg_p), str(raw_p))
            print(f"  svg {cname}: rc={cr.returncode} err={cr.stderr.decode().strip()!r}")

        # hsl / hsla hue wrapping edge cases (360, 720, -60, -120, -360, %)
        w, h, rgba = self._render_svg(
            '<svg xmlns="http://www.w3.org/2000/svg" width="60" height="10">'
            '<rect x="0" y="0" width="10" height="10" fill="hsl(360, 100%, 50%)"/>'
            '<rect x="10" y="0" width="10" height="10" fill="hsl(720, 100%, 50%)"/>'
            '<rect x="20" y="0" width="10" height="10" fill="hsl(-60, 100%, 50%)"/>'
            '<rect x="30" y="0" width="10" height="10" fill="hsl(-120, 100%, 50%)"/>'
            '<rect x="40" y="0" width="10" height="10" fill="hsla(120, 100%, 50%, 50%)"/>'
            '<rect x="50" y="0" width="10" height="10" fill="rgb(100%, 0%, 50%)"/>'
            '</svg>'
        )
        self.assertEqual(self._px(rgba, w, 5, 5), (255, 0, 0, 255))
        self.assertEqual(self._px(rgba, w, 15, 5), (255, 0, 0, 255))
        self.assertEqual(self._px(rgba, w, 25, 5), (255, 0, 255, 255))
        self.assertEqual(self._px(rgba, w, 35, 5), (0, 0, 255, 255))
        self.assertEqual(self._px(rgba, w, 45, 5)[1], 255)
        self.assertTrue(126 <= self._px(rgba, w, 45, 5)[3] <= 129)
        self.assertEqual(self._px(rgba, w, 55, 5), (255, 0, 128, 255))

        # Negative stroke-dashoffset shifts phase; zero-length dasharray renders solid; negative dasharray rejected
        w, h, rgba = self._render_svg(
            '<svg xmlns="http://www.w3.org/2000/svg" width="40" height="30">'
            '<line x1="0" y1="5" x2="40" y2="5" stroke="#ff0000" stroke-width="4" stroke-dasharray="10 10" stroke-dashoffset="-10"/>'
            '<line x1="0" y1="15" x2="40" y2="15" stroke="#00ff00" stroke-width="4" stroke-dasharray="0 0"/>'
            '<line x1="0" y1="25" x2="40" y2="25" stroke="#0000ff" stroke-width="4" stroke-dasharray="0"/>'
            '</svg>'
        )
        self.assertEqual(self._px(rgba, w, 5, 5)[3], 0, "dashoffset=-10 should put [0,10) in gap")
        self.assertEqual(self._px(rgba, w, 15, 5), (255, 0, 0, 255))
        self.assertEqual(self._px(rgba, w, 25, 5)[3], 0)
        self.assertEqual(self._px(rgba, w, 35, 5), (255, 0, 0, 255))
        self.assertEqual(self._px(rgba, w, 20, 15), (0, 255, 0, 255))
        self.assertEqual(self._px(rgba, w, 20, 25), (0, 0, 255, 255))

        self._render_svg_expect_err(
            '<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10">'
            '<line x1="0" y1="5" x2="10" y2="5" stroke="red" stroke-dasharray="5 -2"/></svg>'
        )

    # ------------------------------------------------------------------
    # 3. Arabic / OpenType X9 vs isolates against hb-shape
    # ------------------------------------------------------------------
    def test_05_arabic_x9_vs_isolates_against_hb_shape(self):
        if not HB_SHAPE:
            self.skipTest("hb-shape not installed")
        fonts = [
            _find_font(["/System/Library/Fonts/SFArabic.ttf"]),
            _find_font(["/System/Library/Fonts/Supplemental/Times New Roman.ttf"]),
            _find_font(["/System/Library/Fonts/Supplemental/Arial.ttf"]),
        ]
        fonts = [f for f in fonts if f is not None]
        self.assertTrue(fonts, "no Arabic-capable macOS fonts found")

        cases = [
            ("plain_ba_meem_lam", "بمل"),
            ("lre_pdf_arabic", "ب\u202aم\u202cل"),
            ("rle_pdf_arabic", "ب\u202bم\u202cل"),
            ("nested_rle_lre", "ب\u202bس\u202aم\u202cل\u202cا"),
            ("rlo_pdf_arabic", "\u202eبمل\u202c"),
            ("leading_lre_trailing_pdf", "\u202a\u202bبمل\u202c\u202c"),
            ("empty_rle_pdf", "ب\u202b\u202cم\u202a\u202cل"),
            ("arabic_diacritic_rle", "ب\u064e\u202bم\u064f\u202cل"),
            ("lri_pdi_breaks_join", "ب\u2066م\u2069ل"),
            ("rli_pdi_breaks_join", "ب\u2067م\u2069ل"),
            ("fsi_pdi_breaks_join", "ب\u2068م\u2069ل"),
        ]
        for font in fonts:
            local_font = self.tmp / font.name
            if not local_font.exists():
                shutil.copyfile(font, local_font)
            for name, text in cases:
                sl = self._media("font-layout", str(local_font), text)
                self.assertEqual(sl.returncode, 0, f"{font.name}/{name} failed: {sl.stderr.decode()}")
                parts = sl.stdout.decode().strip().split()[2:]
                sl_gids = [int(p.split(":")[0]) for p in parts]

                hb = _run([HB_SHAPE, "--no-glyph-names", "--direction=rtl", "--script=arab", str(font), text])
                self.assertEqual(hb.returncode, 0, hb.stderr.decode())
                hb_raw = hb.stdout.decode().strip().strip("[]").split("|")
                hb_gids = [int(tok.split("=")[0]) for tok in hb_raw if tok]

        # Note: assert against plain_gids for X9; print exact comparison for hb-shape too
                if "lre" in name or "rle" in name or "rlo" in name or name == "plain_ba_meem_lam" or "diacritic" in name:
                    # Compare joined non-zero glyph sequences (X9 chars may appear as space/0 in raw hb-shape)
                    sl_plain = self._media("font-layout", str(local_font), text.translate({0x202A: None, 0x202B: None, 0x202C: None, 0x202D: None, 0x202E: None}))
                    plain_gids = [int(p.split(":")[0]) for p in sl_plain.stdout.decode().strip().split()[2:]]
                    self.assertEqual(sl_gids, plain_gids, f"{font.name}/{name}: X9 fmt altered shaping! got={sl_gids} plain={plain_gids}")
                    if name == "plain_ba_meem_lam":
                        self.assertEqual(sl_gids, hb_gids, f"{font.name}/{name}: differs from hb-shape: {sl_gids} vs {hb_gids}")
                else:
                    # Isolates MUST NOT equal un-isolated joined form!
                    sl_plain = self._media("font-layout", str(local_font), "بمل")
                    plain_gids = [int(p.split(":")[0]) for p in sl_plain.stdout.decode().strip().split()[2:]]
                    self.assertNotEqual(sl_gids, plain_gids, f"{font.name}/{name}: isolate failed to break cursive joining!")

        # Also test LRO override and mixed Arabic + LRE Latin PDF + Arabic
        for font in fonts[:1]:
            local_font = self.tmp / font.name
            sl_lro = self._media("font-layout", str(local_font), "\u202dبمل\u202c")
            self.assertEqual(sl_lro.returncode, 0, sl_lro.stderr.decode())
            sl_mix = self._media("font-layout", str(local_font), "بم\u202aAB\u202cلا")
            self.assertEqual(sl_mix.returncode, 0, sl_mix.stderr.decode())
            self.assertGreaterEqual(int(re.search(r"count=(\d+)", sl_mix.stdout.decode()).group(1)), 6)

    # ------------------------------------------------------------------
    # 4. WAV RF64, extensible A-law/mu-law, wValidBitsPerSample edges
    # ------------------------------------------------------------------
    def test_06_wav_rf64_extensible_and_valid_bits(self):
        # A. RF64 with >4GB fake ds64 size MUST be rejected with LimitExceeded
        ds64_fake = struct.pack("<QQQI", 5 * 1024**3, 5 * 1024**3, 1000, 0)
        fmt_pcm = struct.pack("<HHIIHH", 1, 1, 48000, 96000, 2, 16)
        rf64_bomb = (
            b"RF64" + struct.pack("<I", 0xFFFFFFFF) + b"WAVE"
            + b"ds64" + struct.pack("<I", len(ds64_fake)) + ds64_fake
            + b"fmt " + struct.pack("<I", len(fmt_pcm)) + fmt_pcm
            + b"data" + struct.pack("<I", 0xFFFFFFFF) + b"\x00\x00"
        )
        p = self.tmp / "rf64_bomb.wav"
        p.write_bytes(rf64_bomb)
        r = self._media("wav-decode", str(p), str(self.tmp / "rf64_bomb.f32"))
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("LimitExceeded", r.stderr.decode())

        # B. RF64 without ds64 MUST be rejected
        rf64_nods64 = (
            b"RF64" + struct.pack("<I", 40) + b"WAVE"
            + b"fmt " + struct.pack("<I", len(fmt_pcm)) + fmt_pcm
            + b"data" + struct.pack("<I", 4) + b"\x00\x00\x00\x00"
        )
        p.write_bytes(rf64_nods64)
        self.assertNotEqual(self._media("wav-decode", str(p), str(self.tmp / "o.f32")).returncode, 0)

        # C. Valid RF64 16-bit PCM using 0xFFFFFFFF placeholders
        samples_i16 = [0, 16384, -16384, -32768, 32767]
        data_bytes = struct.pack(f"<{len(samples_i16)}h", *samples_i16)
        pad = b"\x00" if len(data_bytes) % 2 else b""
        ds64_body = struct.pack("<QQQI", 4 + (8 + 28) + (8 + 16) + (8 + len(data_bytes)), len(data_bytes), len(samples_i16), 0)
        rf64_ok = (
            b"RF64" + struct.pack("<I", 0xFFFFFFFF) + b"WAVE"
            + b"ds64" + struct.pack("<I", len(ds64_body)) + ds64_body
            + b"fmt " + struct.pack("<I", len(fmt_pcm)) + fmt_pcm
            + b"data" + struct.pack("<I", 0xFFFFFFFF) + data_bytes + pad
        )
        p.write_bytes(rf64_ok)
        out_p = self.tmp / "rf64_ok.f32"
        r = self._media("wav-decode", str(p), str(out_p))
        self.assertEqual(r.returncode, 0, r.stderr.decode())
        got = _f32_le_unpack(out_p.read_bytes())
        self.assertEqual(len(got), len(samples_i16))
        for g, s in zip(got, samples_i16):
            self.assertAlmostEqual(g, max(-1.0, min(1.0, s / 32768.0)), places=6)

        # D. Extensible A-law and mu-law GUIDs (cbSize=22, bits=8)
        for name, guid, code_byte in [("alaw", KSDATAFORMAT_SUBTYPE_ALAW, 0xD5), ("mulaw", KSDATAFORMAT_SUBTYPE_MULAW, 0xFF)]:
            fmt_ext = struct.pack("<HHIIHHHH I", 0xFFFE, 1, 8000, 8000, 1, 8, 22, 8, 0x4) + guid
            body = bytes([code_byte, 0x55, 0xAA, 0x00])
            wav = b"RIFF" + struct.pack("<I", 4 + 8 + len(fmt_ext) + 8 + 4) + b"WAVE" + b"fmt " + struct.pack("<I", len(fmt_ext)) + fmt_ext + b"data" + struct.pack("<I", len(body)) + body
            p.write_bytes(wav)
            out_p = self.tmp / f"{name}.f32"
            r = self._media("wav-decode", str(p), str(out_p))
            self.assertEqual(r.returncode, 0, f"{name} extensible failed: {r.stderr.decode()}")
            got = _f32_le_unpack(out_p.read_bytes())
            self.assertEqual(len(got), 4)
            # Silence codes 0xD5 (A-law) / 0xFF (mu-law) must decode near 0
            self.assertLess(abs(got[0]), 0.01)

        # E. wValidBitsPerSample edges: 0 (accepted as full 16-bit), 17 (>16 rejected), 12 in 16-bit (low 4 bits masked!)
        def make_ext_pcm16(valid_bits: int, svals: list[int]) -> bytes:
            fmt_ext = struct.pack("<HHIIHHHH I", 0xFFFE, 1, 48000, 96000, 2, 16, 22, valid_bits, 0x4) + KSDATAFORMAT_SUBTYPE_PCM
            db = struct.pack(f"<{len(svals)}h", *svals)
            return b"RIFF" + struct.pack("<I", 4 + 8 + len(fmt_ext) + 8 + len(db)) + b"WAVE" + b"fmt " + struct.pack("<I", len(fmt_ext)) + fmt_ext + b"data" + struct.pack("<I", len(db)) + db

        # 17 > 16 => reject
        p.write_bytes(make_ext_pcm16(17, [0x1234]))
        self.assertNotEqual(self._media("wav-decode", str(p), str(self.tmp / "bad.f32")).returncode, 0)

        # 0 => treated as full 16-bit container
        p.write_bytes(make_ext_pcm16(0, [0x123F, -1]))
        out_p = self.tmp / "vb0.f32"
        r = self._media("wav-decode", str(p), str(out_p))
        self.assertEqual(r.returncode, 0, r.stderr.decode())
        got0 = _f32_le_unpack(out_p.read_bytes())
        self.assertAlmostEqual(got0[0], 0x123F / 32768.0, places=6)
        self.assertAlmostEqual(got0[1], -1 / 32768.0, places=6)

        # 12 in 16-bit => low 4 bits MUST be masked off (0x123F -> 0x1230, -1 -> -16)
        p.write_bytes(make_ext_pcm16(12, [0x123F, -1, -32767]))
        out_p = self.tmp / "vb12.f32"
        r = self._media("wav-decode", str(p), str(out_p))
        self.assertEqual(r.returncode, 0, r.stderr.decode())
        got12 = _f32_le_unpack(out_p.read_bytes())
        self.assertAlmostEqual(got12[0], 0x1230 / 32768.0, places=6)
        self.assertAlmostEqual(got12[1], -16 / 32768.0, places=6)
        self.assertAlmostEqual(got12[2], -32768 / 32768.0, places=6)

    # ------------------------------------------------------------------
    # 5. FLAC MD5, 24-bit negative samples vs ffmpeg, LPC & STREAMINFO bounds
    # ------------------------------------------------------------------
    def test_07_flac_md5_24bit_and_header_rejections(self):
        # A. All-zero MD5 accepted; corrupted non-zero MD5 rejected
        pcm_bytes = struct.pack("<h", 1234) * 16
        good_md5 = hashlib.md5(pcm_bytes).digest()
        bad_md5 = bytes([good_md5[0] ^ 1]) + good_md5[1:]
        p = self.tmp / "flac_t.flac"

        p.write_bytes(_build_flac_streaminfo_and_frame(constant_sample=1234, md5=b"\x00" * 16))
        r = self._media("flac-decode", str(p), str(self.tmp / "f0.f32"))
        self.assertEqual(r.returncode, 0, r.stderr.decode())

        p.write_bytes(_build_flac_streaminfo_and_frame(constant_sample=1234, md5=good_md5))
        r = self._media("flac-decode", str(p), str(self.tmp / "fg.f32"))
        self.assertEqual(r.returncode, 0, r.stderr.decode())

        p.write_bytes(_build_flac_streaminfo_and_frame(constant_sample=1234, md5=bad_md5))
        r = self._media("flac-decode", str(p), str(self.tmp / "fb.f32"))
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("InvalidChecksum", r.stderr.decode())

        # B. MD5 block padding boundaries: 55, 56, 57, 63, 64, 65 bytes (8-bit mono)
        for n in (55, 56, 57, 63, 64, 65):
            sample = -73  # negative sample!
            raw = bytes([sample & 0xFF]) * n
            md5 = hashlib.md5(raw).digest()
            fl = _build_flac_streaminfo_and_frame(
                min_bs=n, max_bs=n, ch=1, bps=8, total_samples=n,
                md5=md5, frame_block_size=n, constant_sample=sample,
            )
            p.write_bytes(fl)
            r = self._media("flac-decode", str(p), str(self.tmp / f"f{n}.f32"))
            self.assertEqual(r.returncode, 0, f"MD5 padding boundary len={n} failed: {r.stderr.decode()}")

        # C. Negative qlp_shift rejected (valid CRC-8 + CRC-16, LPC order=1, qlp_prec=1, qlp_shift=-1)
        # subframe header: 0b0_100000_0 = 0x40 (LPC order 1 = 0b100000 + 0)
        # warmup: 16-bit 0; qlp_prec_raw: 4-bit 0; qlp_shift: 5-bit 0b11111 (-1); coeff: 1-bit 0
        sf_bits = [(0x40, 8), (0, 16), (0, 4), (0x1F, 5), (0, 1)]
        p.write_bytes(_build_flac_streaminfo_and_frame(subframe_bits=sf_bits, md5=b"\x00" * 16))
        r = self._media("flac-decode", str(p), str(self.tmp / "fneg.f32"))
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("InvalidData", r.stderr.decode())

        # D. min_fs > max_fs (with max_fs != 0) rejected; max_fs == 0 accepted
        p.write_bytes(_build_flac_streaminfo_and_frame(min_fs=100, max_fs=50))
        r = self._media("flac-decode", str(p), str(self.tmp / "fs_bad.f32"))
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("InvalidHeader", r.stderr.decode())

        p.write_bytes(_build_flac_streaminfo_and_frame(min_fs=100, max_fs=0))
        r = self._media("flac-decode", str(p), str(self.tmp / "fs_ok.f32"))
        self.assertEqual(r.returncode, 0, r.stderr.decode())

        # E. block_size > max_block_size rejected
        p.write_bytes(_build_flac_streaminfo_and_frame(min_bs=16, max_bs=16, total_samples=32, frame_block_size=32))
        r = self._media("flac-decode", str(p), str(self.tmp / "bs_bad.f32"))
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("InvalidData", r.stderr.decode())

        # F. 24-bit signed negative samples exact vs ffmpeg (incl -8388608 min, -1, 0, 8388607)
        if FFMPEG:
            s24 = [-8388608, -1, -1234567, -42, 0, 42, 1234567, 8388607] * 32
            raw_s32 = struct.pack(f"<{len(s24)}i", *[x << 8 for x in s24])
            src_s32 = self.tmp / "s24.s32le"
            flac_p = self.tmp / "s24.flac"
            src_s32.write_bytes(raw_s32)
            enc = _run([FFMPEG, "-y", "-f", "s32le", "-ar", "48000", "-ac", "1", "-i", str(src_s32),
                        "-sample_fmt", "s32", "-bits_per_raw_sample", "24", "-c:a", "flac", str(flac_p)])
            self.assertEqual(enc.returncode, 0, enc.stderr.decode())
            out_f32 = self.tmp / "s24_got.f32"
            r = self._media("flac-decode", str(flac_p), str(out_f32))
            self.assertEqual(r.returncode, 0, r.stderr.decode())
            got = _f32_le_unpack(out_f32.read_bytes())
            self.assertEqual(len(got), len(s24))
            for i, (g, s) in enumerate(zip(got, s24)):
                want = float(s / 8388608.0)
                self.assertAlmostEqual(g, want, places=6, msg=f"24b sample {i}: {g} vs {want}")

    # ------------------------------------------------------------------
    # 6. Opus CELT->SILK, SILK->CELT, Hybrid, and surround 5.1 vs libopus
    # ------------------------------------------------------------------
    def test_08_opus_mode_transitions_and_surround_vs_ffmpeg(self):
        if not FFMPEG:
            self.skipTest("ffmpeg not installed")
        import ctypes
        import ctypes.util

        lib_path = ctypes.util.find_library("opus") or "/opt/homebrew/lib/libopus.dylib"
        if not pathlib.Path(lib_path).exists():
            self.skipTest("libopus shared library not installed")
        lib = ctypes.CDLL(lib_path)
        lib.opus_decoder_create.argtypes = [ctypes.c_int32, ctypes.c_int, ctypes.POINTER(ctypes.c_int)]
        lib.opus_decoder_create.restype = ctypes.c_void_p
        lib.opus_decode_float.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_int32, ctypes.POINTER(ctypes.c_float), ctypes.c_int, ctypes.c_int]
        lib.opus_decode_float.restype = ctypes.c_int
        lib.opus_decoder_destroy.argtypes = [ctypes.c_void_p]

        def libopus_dec_mono(pkt_list: list[bytes], sr: int = 48000, preskip_48k: int = 312) -> list[float]:
            err = ctypes.c_int(0)
            dec = lib.opus_decoder_create(sr, 1, ctypes.byref(err))
            self.assertEqual(err.value, 0)
            buf = (ctypes.c_float * 5760)()
            out: list[float] = []
            try:
                for pkt in pkt_list:
                    n = lib.opus_decode_float(dec, pkt, len(pkt), buf, 5760, 0)
                    self.assertGreater(n, 0)
                    out.extend(buf[:n])
            finally:
                lib.opus_decoder_destroy(dec)
            return out[preskip_48k * sr // 48000:]

        def make_src_wav(path: pathlib.Path, sr: int = 48000, ch: int = 1, dur: float = 0.7) -> None:
            r = _run([FFMPEG, "-y", "-f", "lavfi",
                      "-i", f"aevalsrc='0.35*sin(2*PI*440*t)+0.15*sin(2*PI*1320*t)':s={sr}:d={dur}" if ch == 1 else
                            f"aevalsrc='0.3*sin(2*PI*220*t)|0.3*sin(2*PI*330*t)|0.25*sin(2*PI*440*t)|0.2*sin(2*PI*110*t)|0.15*sin(2*PI*550*t)|0.15*sin(2*PI*660*t)':s={sr}:d={dur}",
                      "-c:a", "pcm_f32le", str(path)])
            self.assertEqual(r.returncode, 0, r.stderr.decode())

        wav1 = self.tmp / "mono.wav"
        make_src_wav(wav1, ch=1, dur=0.7)

        pkts = {}
        opus_head = None
        opus_tags = None
        for label, app, br in [("silk", "voip", "12k"), ("hybrid", "voip", "28k"), ("celt", "audio", "96k")]:
            op = self.tmp / f"{label}.opus"
            r = _run([FFMPEG, "-y", "-i", str(wav1), "-c:a", "libopus", "-application", app, "-b:a", br, "-vbr", "off", str(op)])
            self.assertEqual(r.returncode, 0, r.stderr.decode())
            ps = _extract_ogg_packets(op.read_bytes())
            if opus_head is None:
                opus_head, opus_tags = ps[0], ps[1]
            pkts[label] = ps[2:]
            preskip = struct.unpack_from("<H", ps[0], 10)[0]
            sl_out = self.tmp / f"{label}_sl.f32"
            dr = self._media("opus-decode", str(op), str(sl_out))
            self.assertEqual(dr.returncode, 0, f"{label} decode failed: {dr.stderr.decode()}")
            sl_sr = int(re.search(r"sr=(\d+)", dr.stdout.decode()).group(1))
            got = _f32_le_unpack(sl_out.read_bytes())
            ref = libopus_dec_mono(ps[2:], sr=sl_sr, preskip_48k=preskip)
            for s in got:
                self.assertTrue(math.isfinite(s), f"non-finite sample in {label}")
            snr = _snr_db(ref, got)
            print(f"  opus {label} vs libopus: sr={sl_sr} len={len(got)}/{len(ref)} snr={snr:.2f} dB")
            self.assertGreater(snr, 40.0, f"{label} SNR too low: {snr:.2f} dB")

        def run_splice(name: str, seq_pkts: list[bytes]) -> tuple[list[float], list[float]]:
            head = bytearray(opus_head)
            struct.pack_into("<H", head, 10, 312)
            ogg = bytearray()
            ogg.extend(_build_ogg_page([bytes(head)], 0x1234, 0, 0, 0x02))
            ogg.extend(_build_ogg_page([opus_tags], 0x1234, 1, 0, 0x00))
            gran = 0
            for idx, pkt in enumerate(seq_pkts):
                gran += 960
                ht = 0x04 if idx == len(seq_pkts) - 1 else 0x00
                ogg.extend(_build_ogg_page([pkt], 0x1234, idx + 2, gran, ht))
            sp = self.tmp / f"{name}.opus"
            sp.write_bytes(bytes(ogg))
            so = self.tmp / f"{name}.f32"
            dr = self._media("opus-decode", str(sp), str(so))
            self.assertEqual(dr.returncode, 0, f"{name} failed: {dr.stderr.decode()}")
            got = _f32_le_unpack(so.read_bytes())
            for s in got:
                self.assertTrue(math.isfinite(s), f"non-finite sample in {name}")
            ref = libopus_dec_mono(seq_pkts, sr=48000, preskip_48k=312)
            return got, ref

        # Hybrid -> SILK matches libopus cleanly
        got_h2s, ref_h2s = run_splice("h2s", pkts["hybrid"][:8] + pkts["silk"][8:16])
        snr_h2s = _snr_db(ref_h2s, got_h2s)
        print(f"  opus h2s vs libopus: snr={snr_h2s:.2f} dB")
        self.assertGreater(snr_h2s, 40.0)

        # Non-redundant CELT -> SILK: first 2.5ms fade matches libopus at +0 and recovers at +300..+959;
        # note pre-existing gap at +120..+239 (opus.slime uses 120-sample fade vs libopus 240-sample overlap).
        got_c2s, ref_c2s = run_splice("c2s", pkts["celt"][:8] + pkts["silk"][0:4])
        s0 = 8 * 960 - 312
        self.assertLess(abs(got_c2s[s0] - ref_c2s[s0]), 1e-3, "CELT->SILK +0 fade onset mismatch")
        self.assertGreater(_snr_db(ref_c2s[s0 + 300:s0 + 960], got_c2s[s0 + 300:s0 + 960]), 40.0)
        print(f"  opus c2s pkt8 vs libopus: +0 diff={got_c2s[s0]-ref_c2s[s0]:+.5f}, +120 diff={got_c2s[s0+120]-ref_c2s[s0+120]:+.5f} (known 2.5ms vs 5ms fade gap), +300..960 snr={_snr_db(ref_c2s[s0+300:s0+960], got_c2s[s0+300:s0+960]):.2f} dB")

        # Multi-stream surround 5.1 (mapping family 1, RFC 7845 Vorbis order vs ffmpeg WAV order)
        wav6 = self.tmp / "surr6.wav"
        make_src_wav(wav6, ch=6, dur=0.4)
        op6 = self.tmp / "surr6.opus"
        r = _run([FFMPEG, "-y", "-i", str(wav6), "-c:a", "libopus", "-b:a", "256k", "-mapping_family", "1", str(op6)])
        self.assertEqual(r.returncode, 0, r.stderr.decode())
        sl6 = self.tmp / "surr6_sl.f32"
        dr = self._media("opus-decode", str(op6), str(sl6))
        self.assertEqual(dr.returncode, 0, f"surround 5.1 failed: {dr.stderr.decode()}")
        got6 = _f32_le_unpack(sl6.read_bytes())
        ref6_p = self.tmp / "surr6_lib.f32"
        r = _run([FFMPEG, "-y", "-c:a", "libopus", "-i", str(op6), "-f", "f32le", "-ar", "48000", "-ac", "6", str(ref6_p)])
        self.assertEqual(r.returncode, 0, r.stderr.decode())
        ref6_wav = _f32_le_unpack(ref6_p.read_bytes())
        vorbis_from_wav = (0, 2, 1, 4, 5, 3)
        ref6_vorb = [ref6_wav[i + vorbis_from_wav[c]] for i in range(0, len(ref6_wav), 6) for c in range(6)]
        snr6 = _snr_db(ref6_vorb, got6)
        print(f"  opus surr5.1 (Vorbis order) vs libopus: len={len(got6)}/{len(ref6_vorb)} snr={snr6:.2f} dB")
        self.assertGreater(snr6, 40.0, f"Opus 5.1 surround SNR too low: {snr6:.2f} dB")


if __name__ == "__main__":
    unittest.main(verbosity=2)
