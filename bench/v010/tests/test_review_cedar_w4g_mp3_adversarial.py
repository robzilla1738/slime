#!/usr/bin/env python3
"""Blind independent adversarial & oracle-parity tests for Wave 4G D09 MP3 decoder."""

from __future__ import annotations

import math
import os
import random
import struct
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[3]
MEDIA_CLI_PKG = REPO_ROOT / "packages" / "media" / "tests" / "cli"
SLIME_BIN = Path(os.environ.get("SLIME_BIN", "slime"))


def make_mp3_header(
    version_bits: int = 3,   # 3=MPEG1, 2=MPEG2, 0=MPEG2.5
    layer_bits: int = 1,     # 1=L3, 2=L2, 3=L1
    no_crc: int = 1,         # 1=no CRC, 0=CRC present
    br_idx: int = 9,         # MPEG1 L3: 9=128kbps, 1=32kbps
    sr_idx: int = 0,         # MPEG1: 0=44100, 1=48000, 2=32000
    padding: int = 0,
    channel_mode: int = 0,   # 0=stereo, 1=joint stereo, 3=mono
    mode_ext: int = 0,
) -> bytes:
    h = (
        (0x7FF << 21)
        | ((version_bits & 3) << 19)
        | ((layer_bits & 3) << 17)
        | ((no_crc & 1) << 16)
        | ((br_idx & 0xF) << 12)
        | ((sr_idx & 3) << 10)
        | ((padding & 1) << 9)
        | ((channel_mode & 3) << 6)
        | ((mode_ext & 3) << 4)
    )
    return struct.pack(">I", h)


def mpeg1_l3_frame_bytes(br_kbps: int, sr: int, padding: int = 0) -> int:
    return (144 * br_kbps * 1000) // sr + padding


class BitWriter:
    def __init__(self) -> None:
        self.bits: list[int] = []

    def put(self, val: int, n: int) -> None:
        for i in range(n - 1, -1, -1):
            self.bits.append((val >> i) & 1)

    def to_bytes(self) -> bytes:
        while len(self.bits) % 8 != 0:
            self.bits.append(0)
        out = bytearray()
        for i in range(0, len(self.bits), 8):
            b = 0
            for j in range(8):
                b = (b << 1) | self.bits[i + j]
            out.append(b)
        return bytes(out)


def build_m1_l3_frame(
    *,
    br_idx: int = 9,
    br_kbps: int = 128,
    sr_idx: int = 0,
    sr: int = 44100,
    channel_mode: int = 0,
    mode_ext: int = 0,
    has_crc: bool = False,
    main_data_begin: int = 0,
    part2_3_length: int = 0,
    big_values: int = 0,
    global_gain: int = 128,
    scalefac_compress: int = 0,
    win_switch: int = 0,
    block_type: int = 0,
    mixed_block: int = 0,
    table_select: tuple[int, int, int] = (0, 0, 0),
    region0: int = 0,
    region1: int = 0,
    preflag: int = 0,
    scalefac_scale: int = 0,
    count1_table: int = 0,
    payload_byte: int = 0x00,
) -> bytes:
    hdr = make_mp3_header(
        version_bits=3,
        layer_bits=1,
        no_crc=0 if has_crc else 1,
        br_idx=br_idx,
        sr_idx=sr_idx,
        padding=0,
        channel_mode=channel_mode,
        mode_ext=mode_ext,
    )
    fsize = mpeg1_l3_frame_bytes(br_kbps, sr)
    is_mono = channel_mode == 3
    bw = BitWriter()
    bw.put(main_data_begin, 9)
    bw.put(0, 5 if is_mono else 3)  # private bits
    bw.put(0, 4 if is_mono else 8)  # scfsi
    n_gr = 2 if is_mono else 4
    for _ in range(n_gr):
        bw.put(part2_3_length, 12)
        bw.put(big_values, 9)
        bw.put(global_gain, 8)
        bw.put(scalefac_compress, 4)
        bw.put(win_switch, 1)
        if win_switch:
            bw.put(block_type, 2)
            bw.put(mixed_block, 1)
            bw.put(table_select[0], 5)
            bw.put(table_select[1], 5)
            bw.put(0, 3)  # subblock_gain 0
            bw.put(0, 3)  # subblock_gain 1
            bw.put(0, 3)  # subblock_gain 2
        else:
            bw.put(table_select[0], 5)
            bw.put(table_select[1], 5)
            bw.put(table_select[2], 5)
            bw.put(region0, 4)
            bw.put(region1, 3)
        bw.put(preflag, 1)
        bw.put(scalefac_scale, 1)
        bw.put(count1_table, 1)
    side = bw.to_bytes()
    expected_side = 17 if is_mono else 32
    assert len(side) == expected_side, f"side len {len(side)} != {expected_side}"
    prefix = hdr + (b"\x00\x00" if has_crc else b"") + side
    assert fsize > len(prefix)
    return prefix + bytes([payload_byte]) * (fsize - len(prefix))


def read_f32_le(path: Path) -> list[float]:
    raw = path.read_bytes()
    assert len(raw) % 4 == 0, f"PCM byte len {len(raw)} not multiple of 4"
    return list(struct.unpack(f"<{len(raw) // 4}f", raw))


def best_lag_corr_nrmse(ref: list[float], got: list[float], ch: int, max_lag: int = 2400) -> tuple[float, float, int]:
    """Check lag 0 first when lengths match (avoiding periodic-sine lag aliases), else search best lag."""
    ref_n = len(ref) // ch
    got_n = len(got) // ch
    if ref_n == got_n:
        best_lag = 0
    else:
        r0 = ref[::ch]
        g0 = got[::ch]
        start = min(max(0, got_n // 5), max(0, got_n - 4096))
        win = min(4096, got_n - start)
        best_lag = 0
        best_dot = -1e30
        g_seg = g0[start : start + win]
        for lag in range(-max_lag, max_lag + 1):
            rs = start + lag
            if rs < 0 or rs + win > ref_n:
                continue
            r_seg = r0[rs : rs + win]
            dot = sum(a * b for a, b in zip(r_seg, g_seg))
            if dot > best_dot:
                best_dot = dot
                best_lag = lag
    # Compute correlation and NRMSE across full overlapping region at best_lag (all channels).
    g_s = max(0, -best_lag)
    r_s = g_s + best_lag
    n_ov = min(got_n - g_s, ref_n - r_s)
    # Trim 1152-frame boundary warmup/padding from both ends when possible.
    trim = 1152 if n_ov > 4096 else 0
    g_s += trim
    r_s += trim
    n_ov -= 2 * trim
    assert n_ov > 1000, f"overlap too small: {n_ov}"
    rs = ref[r_s * ch : (r_s + n_ov) * ch]
    gs = got[g_s * ch : (g_s + n_ov) * ch]
    dot = sum(a * b for a, b in zip(rs, gs))
    rr = sum(a * a for a in rs)
    gg = sum(b * b for b in gs)
    mse = sum((a - b) ** 2 for a, b in zip(rs, gs)) / len(rs)
    corr = dot / math.sqrt(rr * gg) if rr > 0 and gg > 0 else 0.0
    nrmse = math.sqrt(mse) / math.sqrt(rr / len(rs)) if rr > 0 else float("inf")
    return corr, nrmse, best_lag


def make_wav_pcm16(path: Path, sr: int, ch: int, samples_f32: list[float]) -> None:
    pcm16 = struct.pack(
        f"<{len(samples_f32)}h",
        *[max(-32767, min(32767, int(round(x * 32767.0)))) for x in samples_f32],
    )
    byte_rate = sr * ch * 2
    block_align = ch * 2
    hdr = struct.pack(
        "<4sI4s4sIHHIIHH4sI",
        b"RIFF",
        36 + len(pcm16),
        b"WAVE",
        b"fmt ",
        16,
        1,
        ch,
        sr,
        byte_rate,
        block_align,
        16,
        b"data",
        len(pcm16),
    )
    path.write_bytes(hdr + pcm16)


class TestReviewCedarW4GMp3Adversarial(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls._tmp = tempfile.TemporaryDirectory(prefix="slime_w4g_cedar_")
        cls.tmp = Path(cls._tmp.name).resolve()
        override = os.environ.get("MEDIA_CLI_BIN")
        if override:
            cls.media_cli = Path(override).resolve()
            return
        out_dir = cls.tmp / "build"
        res = subprocess.run(
            [
                str(SLIME_BIN),
                "build",
                str(MEDIA_CLI_PKG),
                "--backend",
                "native",
                "--release",
                "--locked",
                "--offline",
                "-o",
                str(out_dir),
            ],
            cwd=REPO_ROOT,
            capture_output=True,
            text=True,
            timeout=240,
        )
        if res.returncode != 0:
            raise RuntimeError(
                f"Failed to build media_cli (rc={res.returncode}):\n{res.stdout}\n{res.stderr}"
            )
        bins = [p for p in sorted(out_dir.iterdir()) if p.is_file() and os.access(p, os.X_OK)]
        if len(bins) != 1:
            raise RuntimeError(f"Expected 1 built binary in {out_dir}, found: {[p.name for p in out_dir.iterdir()]}")
        cls.media_cli = bins[0]

    @classmethod
    def tearDownClass(cls) -> None:
        cls._tmp.cleanup()

    def run_cli(self, *args: str, timeout: int = 30) -> subprocess.CompletedProcess[str]:
        env = os.environ.copy()
        env["SLIME_GRANT_FS_ROOT"] = str(self.tmp)
        env.pop("SLIME_GRANT_FS_RO", None)
        return subprocess.run(
            [str(self.media_cli), *args],
            cwd=str(self.tmp),
            env=env,
            capture_output=True,
            text=True,
            timeout=timeout,
        )

    def assert_fails_closed(self, name: str, data: bytes, expected_kind: str | None = None) -> None:
        inp = self.tmp / f"{name}.mp3"
        out = self.tmp / f"{name}.pcm"
        inp.write_bytes(data)
        res = self.run_cli("mp3-decode", inp.name, out.name)
        self.assertGreaterEqual(res.returncode, 0, f"{name}: killed by signal {res.returncode}")
        self.assertNotIn("ERR read_failed", res.stderr, f"{name}: Fs sandbox denied input read")
        self.assertNotEqual(res.returncode, 0, f"{name}: unexpectedly succeeded: {res.stdout}")
        if expected_kind is not None:
            self.assertIn(
                f"ERR {expected_kind}",
                res.stderr,
                f"{name}: expected ERR {expected_kind}, got rc={res.returncode} stderr={res.stderr!r}",
            )

    def test_real_audio_oracle_parity_including_transients_and_low_bitrate(self) -> None:
        cases = [
            ("multitone_44k_stereo", 44100, 2, "192k", ["-joint_stereo", "0"], 0.995, 0.10, False, False),
            ("mono_48k", 48000, 1, "96k", [], 0.995, 0.10, False, False),
            ("jstereo_32k_is", 44100, 2, "32k", ["-joint_stereo", "1"], 0.990, 0.15, False, False),
            ("transient_short_blocks", 44100, 2, "128k", ["-joint_stereo", "1"], 0.990, 0.15, True, False),
            ("id3v2_id3v1_32k_sr", 32000, 2, "128k", [], 0.995, 0.10, False, True),
        ]
        for name, sr, ch, br, extra_args, min_corr, max_nrmse, transient, with_tags in cases:
            n_frames = sr  # 1 second
            samples: list[float] = []
            for n in range(n_frames):
                t = n / sr
                if transient:
                    # Sharp impulses separated by quiet spans force block_type 1 -> 2 -> 3.
                    phase = n % (sr // 4)
                    v_l = 0.85 * math.exp(-phase / 18.0) * math.sin(2.0 * math.pi * 1760.0 * t)
                    v_r = 0.85 * math.exp(-((n + 500) % (sr // 4)) / 18.0) * math.sin(2.0 * math.pi * 2637.0 * t)
                else:
                    v_l = 0.40 * math.sin(2.0 * math.pi * 440.0 * t) + 0.25 * math.sin(2.0 * math.pi * 1320.0 * t)
                    v_r = 0.35 * math.sin(2.0 * math.pi * 660.0 * t) + 0.25 * math.sin(2.0 * math.pi * 990.0 * t)
                if ch == 1:
                    samples.append(v_l)
                else:
                    samples.extend([v_l, v_r])
            wav = self.tmp / f"{name}.wav"
            mp3 = self.tmp / f"{name}.mp3"
            ref_pcm = self.tmp / f"{name}.ref.f32"
            got_pcm = self.tmp / f"{name}.got.f32"
            make_wav_pcm16(wav, sr, ch, samples)
            enc_cmd = ["ffmpeg", "-y", "-v", "error", "-i", str(wav), "-c:a", "libmp3lame", "-b:a", br, *extra_args]
            if with_tags:
                enc_cmd += ["-id3v2_version", "3", "-write_id3v1", "1", "-metadata", "title=CedarOracle"]
            else:
                enc_cmd += ["-write_xing", "0", "-id3v2_version", "0"]
            enc_cmd.append(str(mp3))
            subprocess.run(enc_cmd, check=True, timeout=30)

            subprocess.run(
                ["ffmpeg", "-y", "-v", "error", "-i", str(mp3), "-f", "f32le", "-acodec", "pcm_f32le", str(ref_pcm)],
                check=True,
                timeout=30,
            )
            res = self.run_cli("mp3-decode", mp3.name, got_pcm.name)
            self.assertEqual(res.returncode, 0, f"{name}: decode failed rc={res.returncode} stderr={res.stderr}")
            ref = read_f32_le(ref_pcm)
            got = read_f32_le(got_pcm)
            self.assertTrue(all(math.isfinite(x) and -1.0 <= x <= 1.0 for x in got), f"{name}: non-finite or out-of-range PCM")
            corr, nrmse, lag = best_lag_corr_nrmse(ref, got, ch)
            self.assertGreaterEqual(corr, min_corr, f"{name}: corr={corr:.6f} < {min_corr} (nrmse={nrmse:.6f}, lag={lag})")
            self.assertLessEqual(nrmse, max_nrmse, f"{name}: nrmse={nrmse:.6f} > {max_nrmse} (corr={corr:.6f}, lag={lag})")

    def test_unsupported_variants_and_structural_errors_fail_closed(self) -> None:
        self.assert_fails_closed("empty", b"", "Empty")
        self.assert_fails_closed("tiny_3b", b"\xff\xfb\x90", "InvalidData")
        self.assert_fails_closed("garbage", b"NOT_AN_MP3_STREAM_AT_ALL", "InvalidMagic")
        self.assert_fails_closed("trunc_hdr", make_mp3_header() + b"\x00" * 10, "Truncated")
        self.assert_fails_closed("id3v2_trunc", b"ID3\x03\x00\x00\x00\x00\x02\x00" + b"\x00" * 20, "Truncated")
        self.assert_fails_closed("id3v2_bad_synchsafe", b"ID3\x03\x00\x00\x80\x00\x00\x00" + b"\x00" * 20, "InvalidHeader")
        self.assert_fails_closed("id3v2_only_id3v1", b"ID3\x03\x00\x00\x00\x00\x00\x00" + b"TAG" + b"\x00" * 125, "InvalidData")

        # Non-MPEG-1 Layer III MUST fail closed with UnsupportedFeature.
        m2_l3 = make_mp3_header(version_bits=2, layer_bits=1, br_idx=5, sr_idx=0)
        m2_fsize = (72 * 40 * 1000) // 22050
        self.assert_fails_closed("mpeg2_l3", m2_l3 + b"\x00" * (m2_fsize - 4), "UnsupportedFeature")

        m25_l3 = make_mp3_header(version_bits=0, layer_bits=1, br_idx=4, sr_idx=0)
        m25_fsize = (72 * 32 * 1000) // 11025
        self.assert_fails_closed("mpeg25_l3", m25_l3 + b"\x00" * (m25_fsize - 4), "UnsupportedFeature")

        m1_l2 = make_mp3_header(version_bits=3, layer_bits=2, br_idx=9, sr_idx=0)
        m1_l2_fsize = (144 * 160 * 1000) // 44100
        self.assert_fails_closed("mpeg1_l2", m1_l2 + b"\x00" * (m1_l2_fsize - 4), "UnsupportedFeature")

        m1_l1 = make_mp3_header(version_bits=3, layer_bits=3, br_idx=5, sr_idx=0)
        m1_l1_fsize = ((12 * 160 * 1000) // 44100) * 4
        self.assert_fails_closed("mpeg1_l1", m1_l1 + b"\x00" * (m1_l1_fsize - 4), "UnsupportedFeature")

        # Trailing garbage byte after a valid frame.
        good = build_m1_l3_frame()
        self.assert_fails_closed("trailing_garbage", good + b"\xAA", "InvalidData")

        # Side-info validation attacks.
        self.assert_fails_closed("big_values_289", build_m1_l3_frame(big_values=289), "InvalidData")
        self.assert_fails_closed("block_type_0_switched", build_m1_l3_frame(win_switch=1, block_type=0), "InvalidData")
        self.assert_fails_closed("part23_overflow", build_m1_l3_frame(part2_3_length=4095), "Truncated")

        # Mixed MPEG-1 L3 frame 0 + MPEG-2 L3 frame 1.
        self.assert_fails_closed("mixed_m1_m2", good + m2_l3 + b"\x00" * (m2_fsize - 4), "UnsupportedFeature")

    def test_midstream_channel_and_samplerate_switch_must_fail_closed(self) -> None:
        # Frame 0 mono 44.1kHz, Frame 1 stereo 44.1kHz (would double PCM output and corrupt labels/budget).
        f_mono = build_m1_l3_frame(channel_mode=3, sr_idx=0, sr=44100)
        f_stereo = build_m1_l3_frame(channel_mode=0, sr_idx=0, sr=44100)
        self.assert_fails_closed("midstream_ch_switch", f_mono + f_stereo)

        # Frame 0 44.1kHz, Frame 1 48kHz.
        f_44k = build_m1_l3_frame(channel_mode=0, sr_idx=0, sr=44100)
        f_48k = build_m1_l3_frame(channel_mode=0, sr_idx=1, sr=48000)
        self.assert_fails_closed("midstream_sr_switch", f_44k + f_48k)

    def test_corrupted_huffman_reservoir_and_crc_never_panic_or_hang(self) -> None:
        rng = random.Random(20261231)
        cases = [
            ("all_ff_max_bigvals", build_m1_l3_frame(big_values=288, region0=15, region1=7, part2_3_length=3000, table_select=(15, 23, 31), payload_byte=0xFF) * 2),
            ("all_00_max_bigvals", build_m1_l3_frame(big_values=288, region0=15, region1=7, part2_3_length=3000, table_select=(13, 16, 24), payload_byte=0x00) * 2),
            ("short_all_ff", build_m1_l3_frame(win_switch=1, block_type=2, mixed_block=0, big_values=288, part2_3_length=3000, table_select=(23, 31, 0), scalefac_compress=15, payload_byte=0xFF) * 2),
            ("mixed_all_ff", build_m1_l3_frame(win_switch=1, block_type=2, mixed_block=1, big_values=288, part2_3_length=3000, table_select=(15, 31, 0), scalefac_compress=15, payload_byte=0xFF) * 2),
            ("mdb_511_frame0", build_m1_l3_frame(main_data_begin=511, part2_3_length=100, payload_byte=0xA5) + build_m1_l3_frame(main_data_begin=128, part2_3_length=500, payload_byte=0x5A)),
            ("crc_frame", build_m1_l3_frame(has_crc=True, big_values=120, part2_3_length=1500, table_select=(1, 5, 16), payload_byte=0xAA)),
        ]
        # Add 20 randomized main-data fuzz frames with valid side-info headers.
        for idx in range(20):
            ts = (rng.randint(0, 31), rng.randint(0, 31), rng.randint(0, 31))
            wsw = rng.randint(0, 1)
            bt = rng.choice([1, 2, 3]) if wsw else 0
            mb = rng.randint(0, 1) if (wsw and bt == 2) else 0
            f = bytearray(
                build_m1_l3_frame(
                    br_idx=9,
                    br_kbps=128,
                    sr_idx=0,
                    sr=44100,
                    channel_mode=rng.choice([0, 1, 3]),
                    mode_ext=rng.randint(0, 3),
                    big_values=rng.randint(0, 288),
                    global_gain=rng.randint(0, 255),
                    scalefac_compress=rng.randint(0, 15),
                    win_switch=wsw,
                    block_type=bt,
                    mixed_block=mb,
                    table_select=ts,
                    region0=rng.randint(0, 15),
                    region1=rng.randint(0, 7),
                    part2_3_length=rng.randint(0, 2500),
                    preflag=rng.randint(0, 1),
                    scalefac_scale=rng.randint(0, 1),
                    count1_table=rng.randint(0, 1),
                )
            )
            # Randomize main-data payload bytes only (keep valid header + side info).
            side_len = 17 if ((f[3] >> 6) & 3) == 3 else 32
            for p in range(4 + side_len, len(f)):
                f[p] = rng.randint(0, 255)
            cases.append((f"fuzz_{idx}", bytes(f)))

        for name, data in cases:
            inp = self.tmp / f"{name}.mp3"
            out = self.tmp / f"{name}.f32"
            inp.write_bytes(data)
            res = self.run_cli("mp3-decode", inp.name, out.name, timeout=15)
            self.assertGreaterEqual(res.returncode, 0, f"{name}: crashed with signal {res.returncode}")
            self.assertIn(res.returncode, (0, 1), f"{name}: unexpected rc={res.returncode} stderr={res.stderr}")
            if res.returncode == 0:
                samples = read_f32_le(out)
                self.assertTrue(
                    all(math.isfinite(x) and -1.0 <= x <= 1.0 for x in samples),
                    f"{name}: non-finite or out-of-range PCM sample emitted",
                )


if __name__ == "__main__":
    unittest.main(verbosity=2)
