"""Differential tests for MPEG-1/2 Audio Layer I (MP1) and Layer II (MP2)."""
import math
from pathlib import Path
import random
import struct
import subprocess
import sys
import tempfile
import wave

from test_h264 import decode, ffmpeg


def write_wav_s16(path: Path, rate: int, channels: int, samples: list[int]) -> None:
    with wave.open(str(path), "wb") as w:
        w.setnchannels(channels)
        w.setsampwidth(2)
        w.setframerate(rate)
        w.writeframes(struct.pack(f"<{len(samples)}h", *samples))


def correlation(actual: tuple[float, ...], ref: tuple[float, ...]) -> float:
    num = sum(a * b for a, b in zip(actual, ref))
    da = sum(a * a for a in actual)
    db = sum(b * b for b in ref)
    return num / math.sqrt(da * db) if da > 0.0 and db > 0.0 else 0.0


def crc16_mpeg(hdr_word: int, protected_bits: list[int]) -> int:
    crc = 0xFFFF
    for shift in range(15, -1, -1):
        bit = (hdr_word >> shift) & 1
        msb = (crc >> 15) & 1
        crc = (crc << 1) & 0xFFFF
        if msb ^ bit:
            crc ^= 0x8005
    for bit in protected_bits:
        msb = (crc >> 15) & 1
        crc = (crc << 1) & 0xFFFF
        if msb ^ bit:
            crc ^= 0x8005
    return crc


def build_mp1_stream(
    cmode: int,
    mext: int,
    has_crc: bool = False,
    alloc_val: int = 5,
    sr_idx: int = 1,
    br_idx: int = 6,
    frames: int = 4,
) -> bytes:
    """Synthesize a valid ISO/IEC 11172-3 Layer I bitstream decoded by ffmpeg mp1float."""
    rates = (44100, 48000, 32000)
    bitrates = (0, 32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448)
    sr = rates[sr_idx]
    br = bitrates[br_idx]
    channels = 1 if cmode == 3 else 2
    bound = 32 if cmode != 1 else (mext + 1) * 4
    frame_bytes = ((12 * br * 1000) // sr) * 4
    prot = 0 if has_crc else 1
    out = bytearray()
    for fi in range(frames):
        hdr = (
            (0xFFE << 20)
            | (3 << 19)
            | (3 << 17)
            | (prot << 16)
            | (br_idx << 12)
            | (sr_idx << 10)
            | (cmode << 6)
            | (mext << 4)
        )
        bits: list[int] = []

        def put(val: int, width: int) -> None:
            for shift in range(width - 1, -1, -1):
                bits.append((val >> shift) & 1)

        if has_crc:
            put(0x0000, 16)
        active_indep = 4
        active_js = 8
        for sb in range(bound):
            for _ in range(channels):
                put(alloc_val if sb < active_indep else 0, 4)
        for sb in range(bound, 32):
            put(alloc_val if sb < active_js else 0, 4)
        if has_crc:
            crc = crc16_mpeg(hdr, bits[16:])
            for shift in range(16):
                bits[shift] = (crc >> (15 - shift)) & 1
        for sb in range(32):
            for c in range(channels):
                active = sb < active_indep if sb < bound else sb < active_js
                if active:
                    put(8 + (fi + sb * 3 + c * 5) % 10, 6)
        nb = alloc_val + 1
        mod = (1 << nb) - 1
        for g in range(12):
            for sb in range(32):
                if sb < bound:
                    for c in range(channels):
                        if sb < active_indep:
                            put((fi * 17 + g * 13 + sb * 7 + c * 19) % mod, nb)
                elif sb < active_js:
                    put((fi * 11 + g * 9 + sb * 5) % mod, nb)
        target_bits = (frame_bytes - 4) * 8
        assert len(bits) <= target_bits, (len(bits), target_bits)
        bits.extend([0] * (target_bits - len(bits)))
        body = bytes(
            int("".join(str(b) for b in bits[i : i + 8]), 2)
            for i in range(0, len(bits), 8)
        )
        out.extend(struct.pack(">I", hdr))
        out.extend(body)
    return bytes(out)


def build_mp2_joint_stereo_stream(mext: int, has_crc: bool = False, frames: int = 4) -> bytes:
    """Synthesize MPEG-1 Layer II joint-stereo (mode=1) intensity-coded stream."""
    # 48 kHz, 128 kbps stereo -> br_per_ch = 64 -> Table B.2a (sblimit=27), frame=384 B
    bound = min(27, (mext + 1) * 4)
    prot = 0 if has_crc else 1
    hdr = (0xFFE << 20) | (3 << 19) | (2 << 17) | (prot << 16) | (8 << 12) | (1 << 10) | (1 << 6) | (mext << 4)
    nbal = [4] * 11 + [3] * 12 + [2] * 4
    out = bytearray()
    for fi in range(frames):
        bits: list[int] = []

        def put(val: int, width: int) -> None:
            for shift in range(width - 1, -1, -1):
                bits.append((val >> shift) & 1)

        if has_crc:
            put(0x0000, 16)

        # Put alloc=3 (7 levels, 3b ungrouped for sb 0..2 or 5 levels, 7b grouped for sb 3..10)
        # Keep active bands compact: sb 0..1 independent, sb bound and bound+1 intensity-coded
        js_sb0 = bound
        js_sb1 = bound + 1
        for sb in range(bound):
            for _ in range(2):
                put(4 if sb < 2 else 0, nbal[sb])  # sb 0..1: alloc 4 -> 31 levels (5b)
        for sb in range(bound, 27):
            put(3 if sb in (js_sb0, js_sb1) else 0, nbal[sb])
        # scfsi
        for sb in range(27):
            for _ in range(2):
                if sb < 2 or sb in (js_sb0, js_sb1):
                    put(0, 2)  # 3 distinct scalefactors
        # scalefactors (different L vs R on intensity bands to prove joint-stereo panning!)
        # Keep amplitudes within [-1.0, 1.0] so unclipped mp2float matches clamped f32 PCM.
        if has_crc:
            crc = crc16_mpeg(hdr, bits[16:])
            for shift in range(16):
                bits[shift] = (crc >> (15 - shift)) & 1
        for sb in range(27):
            for c in range(2):
                if sb < 2 or sb in (js_sb0, js_sb1):
                    base = 12 if c == 0 else 18
                    for p_idx in range(3):
                        put(base + (sb + p_idx) % 4, 6)
        # 12 granules x 3 samples
        for g in range(12):
            for sb in range(27):
                if sb < 2:
                    for c in range(2):
                        for t in range(3):
                            put((fi * 13 + g * 7 + sb * 5 + c * 11 + t * 3) % 31, 5)
                elif sb in (js_sb0, js_sb1):
                    # B.2a: sb 3..10 alloc=3 -> 7 levels (3b ungrouped); sb 11..22 alloc=3 -> 7 levels (3b ungrouped)
                    for t in range(3):
                        put((fi * 19 + g * 5 + sb * 3 + t * 2) % 7, 3)
        target_bits = (384 - 4) * 8
        assert len(bits) <= target_bits, (len(bits), target_bits)
        bits.extend([0] * (target_bits - len(bits)))
        body = bytes(
            int("".join(str(b) for b in bits[i : i + 8]), 2)
            for i in range(0, len(bits), 8)
        )
        out.extend(struct.pack(">I", hdr))
        out.extend(body)
    return bytes(out)


def check_decode_matches(cli: Path, path: Path, out: Path, decoder: str, sr: int, ch: int, label: str) -> None:
    ref_bytes = ffmpeg("-c:a", decoder, "-i", path, "-f", "f32le", "-")
    ref = struct.unpack(f"<{len(ref_bytes) // 4}f", ref_bytes)
    run = decode(cli, path, out, "mp3-decode")
    assert run.returncode == 0, f"[{label}] rc={run.returncode} stderr={run.stderr!r}"
    assert f"sr={sr}".encode() in run.stdout and f"ch={ch}".encode() in run.stdout, run.stdout
    got_bytes = out.read_bytes()
    assert len(got_bytes) == len(ref_bytes), f"[{label}] len {len(got_bytes)} != {len(ref_bytes)}"
    got = struct.unpack(f"<{len(got_bytes) // 4}f", got_bytes)
    assert all(math.isfinite(x) and -1.0 <= x <= 1.0 for x in got), f"[{label}] out of range"
    corr = correlation(got, ref)
    max_err = max(abs(a - b) for a, b in zip(got, ref))
    assert corr >= 0.9999, f"[{label}] corr={corr:.8f} max_err={max_err:.3e}"
    print(f"PASS {label:32s} sr={sr:5d} ch={ch} corr={corr:.8f} max_err={max_err:.2e}")


def exercise(cli: Path, root: Path) -> None:
    rng = random.Random(2027)
    out = root / "out.f32"

    # 1. Real ffmpeg MP2 encodes covering B.2a, B.2b, B.2c, B.2d, and MPEG-2 LSF Table B.1
    cases = [
        (48000, 1, "32k", "mp2-m1-48k-mono-b2c"),
        (48000, 1, "128k", "mp2-m1-48k-mono-b2a"),
        (48000, 2, "64k", "mp2-m1-48k-stereo-b2c"),
        (48000, 2, "192k", "mp2-m1-48k-stereo-b2a"),
        (44100, 1, "48k", "mp2-m1-44k-mono-b2c"),
        (44100, 2, "128k", "mp2-m1-44k-stereo-b2a"),
        (44100, 2, "256k", "mp2-m1-44k-stereo-b2b"),
        (32000, 1, "32k", "mp2-m1-32k-mono-b2d"),
        (32000, 2, "128k", "mp2-m1-32k-stereo-b2a"),
        (32000, 2, "256k", "mp2-m1-32k-stereo-b2b"),
        (24000, 1, "48k", "mp2-m2-24k-mono-lsf"),
        (24000, 2, "64k", "mp2-m2-24k-stereo-lsf"),
        (22050, 1, "32k", "mp2-m2-22k-mono-lsf"),
        (22050, 2, "80k", "mp2-m2-22k-stereo-lsf"),
        (16000, 1, "16k", "mp2-m2-16k-mono-lsf"),
        (16000, 2, "48k", "mp2-m2-16k-stereo-lsf"),
    ]
    for sr, ch, br, label in cases:
        wav = root / f"{label}.wav"
        mp2 = root / f"{label}.mp2"
        n = 1152 * 5
        samples = [
            int(10000 * math.sin(2 * math.pi * 440 * (i // ch) / sr) + rng.randint(-6000, 6000))
            if (i % ch == 0)
            else int(9000 * math.sin(2 * math.pi * 990 * (i // ch) / sr) + rng.randint(-6000, 6000))
            for i in range(n * ch)
        ]
        write_wav_s16(wav, sr, ch, samples)
        ffmpeg("-y", "-i", wav, "-c:a", "mp2", "-b:a", br, mp2)
        check_decode_matches(cli, mp2, out, "mp2float", sr, ch, label)

    # 2. MP2 Joint Stereo (intensity coding) across all bound values (mext=0,1,2,3)
    for mext in range(4):
        js_path = root / f"mp2_js_{mext}.mp2"
        js_path.write_bytes(build_mp2_joint_stereo_stream(mext))
        check_decode_matches(cli, js_path, out, "mp2float", 48000, 2, f"mp2-js-bound-{(mext + 1) * 4}")

    # 3. MP1 (Layer I) mono, stereo, joint stereo (bound=4,8,12), and CRC
    for cmode, mext, crc, label in [
        (3, 0, False, "mp1-48k-mono"),
        (0, 0, False, "mp1-48k-stereo"),
        (0, 0, True, "mp1-48k-stereo-crc"),
        (1, 0, False, "mp1-48k-js-bound-4"),
        (1, 1, False, "mp1-48k-js-bound-8"),
        (1, 2, False, "mp1-48k-js-bound-12"),
    ]:
        ch = 1 if cmode == 3 else 2
        mp1 = root / f"{label}.mp1"
        mp1.write_bytes(build_mp1_stream(cmode, mext, has_crc=crc))
        check_decode_matches(cli, mp1, out, "mp1float", 48000, ch, label)

    # 4. Negative / fail-closed controls (forbidden alloc=15 in MP1, truncated frame, layer switch)
    prior = root / "prior.f32"
    prior.write_bytes(b"untouched")
    bad_mp1_alloc = bytearray(build_mp1_stream(3, 0, frames=1))
    bad_mp1_alloc[4] = 0xF0  # sb0 alloc = 15 (forbidden in ISO 11172-3 Layer I)
    bad_path = root / "bad_alloc.mp1"
    bad_path.write_bytes(bytes(bad_mp1_alloc))
    r = decode(cli, bad_path, prior, "mp3-decode")
    assert r.returncode == 1 and b"InvalidData" in r.stderr, r
    assert prior.read_bytes() == b"untouched"

    # Truncated MP2 frame
    good_mp2 = (root / "mp2-m1-48k-mono-b2a.mp2").read_bytes()
    trunc_path = root / "trunc.mp2"
    trunc_path.write_bytes(good_mp2[:-5])
    r = decode(cli, trunc_path, prior, "mp3-decode")
    assert r.returncode == 1 and b"Truncated" in r.stderr, r

    # Mid-stream layer switch (MP1 -> MP2)
    mix_path = root / "mix.mp2"
    mix_path.write_bytes(build_mp1_stream(3, 0, frames=1) + good_mp2[:384])
    r = decode(cli, mix_path, prior, "mp3-decode")
    assert r.returncode == 1 and b"UnsupportedFeature" in r.stderr, r

    # Bit-budget overflow in Layer II (all allocations set to max so sample payload exceeds frame_bytes)
    bad_mp2 = bytearray(good_mp2[:384])
    for i in range(4, 24):
        bad_mp2[i] = 0xFF
    bad_mp2_path = root / "bad_budget.mp2"
    bad_mp2_path.write_bytes(bytes(bad_mp2))
    r = decode(cli, bad_mp2_path, prior, "mp3-decode")
    assert r.returncode == 1 and b"ERR " in r.stderr, r
    assert prior.read_bytes() == b"untouched"

    # Layer II grouped codeword overflow (cw=31 >= 27 for 3-level 5-bit codeword)
    bad_cw = bytearray(384)
    bad_cw[0:4] = b"\xff\xfd\x84\xc0"
    bad_cw[4] = 0x10
    bad_cw[17] = 0x0F
    bad_cw[18] = 0x80
    bad_cw_path = root / "bad_cw.mp2"
    bad_cw_path.write_bytes(bytes(bad_cw))
    r = decode(cli, bad_cw_path, prior, "mp3-decode")
    assert r.returncode == 1 and b"InvalidData" in r.stderr, r
    assert prior.read_bytes() == b"untouched"

    # MPEG-1 Layer II with CRC protection bit enabled
    crc_mp2 = root / "crc_mp2.mp2"
    crc_mp2.write_bytes(build_mp2_joint_stereo_stream(0, has_crc=True))
    check_decode_matches(cli, crc_mp2, out, "mp2float", 48000, 2, "mp2-js-bound-4-crc")

    # Corrupted CRC-16 in MP1 and MP2 must fail closed with InvalidChecksum
    bad_crc_mp1 = bytearray((root / "mp1-48k-stereo-crc.mp1").read_bytes())
    bad_crc_mp1[4] ^= 0x01
    bad_crc_mp1_p = root / "bad_crc.mp1"
    bad_crc_mp1_p.write_bytes(bytes(bad_crc_mp1))
    r = decode(cli, bad_crc_mp1_p, prior, "mp3-decode")
    assert r.returncode == 1 and b"InvalidChecksum" in r.stderr, r
    assert prior.read_bytes() == b"untouched"

    bad_crc_mp2 = bytearray(crc_mp2.read_bytes())
    bad_crc_mp2[5] ^= 0x80
    bad_crc_mp2_p = root / "bad_crc.mp2"
    bad_crc_mp2_p.write_bytes(bytes(bad_crc_mp2))
    r = decode(cli, bad_crc_mp2_p, prior, "mp3-decode")
    assert r.returncode == 1 and b"InvalidChecksum" in r.stderr, r
    assert prior.read_bytes() == b"untouched"

    # Layer II probe returns l=2, Layer I probe returns l=1
    import os
    env = {**os.environ, "SLIME_GRANT_FS_ROOT": str(root)}
    pr1 = subprocess.run([cli, "mp3-probe", "mp1-48k-mono.mp1"], cwd=root, env=env, capture_output=True)
    assert pr1.returncode == 0 and b"l=1" in pr1.stdout, pr1
    pr2 = subprocess.run([cli, "mp3-probe", "mp2-m1-48k-mono-b2a.mp2"], cwd=root, env=env, capture_output=True)
    assert pr2.returncode == 0 and b"l=2" in pr2.stdout, pr2

    print("ALL HELIUM2 MP1/MP2 TESTS PASSED")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as td:
        exercise(Path(sys.argv[1]).resolve(), Path(td))
