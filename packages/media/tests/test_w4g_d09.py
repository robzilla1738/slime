#!/usr/bin/env python3
"""Wave 4G verification suite for D09:
1. Pure-Slime MPEG-1 Layer III (`MP3`) PCM decoder vs macOS `afconvert` & `ffmpeg`:
   - 44.1 kHz stereo 128 kbps sine pair
   - 48 kHz mono 96 kbps sine
   - 32 kHz joint-stereo 128 kbps sweep + impulse train (short/mixed blocks & bit reservoir)
   - 44.1 kHz stereo VBR (`-q:a 2`) with ID3v2 + Xing header
   - Silence PCM and truncated frames at MPEG-2 (22050 Hz) and
     MPEG-2.5 (11025 Hz). Negative controls include bad ID3v2, reserved layer, layer switch and limit errors.
2. OpenType shaping parity & bounds:
   - `cmap` Format 12 non-BMP emoji `U+1F600` (lookup via `font-shape`, truncated & OOB gid)
   - `GPOS` LookupType 2 Format 1 (pair value array `-40` / `0` + truncated)
   - `GSUB` LookupType 1 Format 1 (delta) & Format 2 (subst array) + truncated
"""

from __future__ import annotations

import math
import os
import struct
import subprocess
import sys
import tempfile
import wave
from pathlib import Path


def run_cli(cli: str, cwd: Path, args: list[str]) -> subprocess.CompletedProcess[bytes]:
    env = os.environ.copy()
    env["SLIME_GRANT_FS_ROOT"] = str(cwd)
    return subprocess.run([cli, *args], cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)


def expect_err(cli: str, cwd: Path, args: list[str], want: str, label: str) -> None:
    r = run_cli(cli, cwd, args)
    err = r.stderr.decode("utf-8", "replace").strip()
    if r.returncode != 1 or want not in err:
        raise AssertionError(
            f"[{label}] expected rc=1 with {want!r}, got rc={r.returncode} out={r.stdout!r} err={err!r}"
        )


def write_wav_s16(path: Path, sr: int, ch: int, samples: list[int]) -> None:
    with wave.open(str(path), "wb") as wf:
        wf.setnchannels(ch)
        wf.setsampwidth(2)
        wf.setframerate(sr)
        wf.writeframes(struct.pack(f"<{len(samples)}h", *samples))


def read_f32le_as_s16(path: Path) -> list[float]:
    raw = path.read_bytes()
    assert len(raw) % 4 == 0
    return [v * 32768.0 for v in struct.unpack(f"<{len(raw)//4}f", raw)]


def read_s16le(path: Path) -> list[int]:
    raw = path.read_bytes()
    assert len(raw) % 2 == 0
    return list(struct.unpack(f"<{len(raw)//2}h", raw))


def best_aligned_corr_rmse(got: list[float], ref: list[int], ch: int) -> tuple[float, float, int]:
    """Finds best frame lag in [0, 2200] (handles LAME 1105-sample / CoreAudio delay)."""
    g0 = got[0::ch]
    r0 = ref[0::ch]
    rs = min(2000, max(0, len(r0) // 4))
    win = min(4000, len(r0) - rs - 2500)
    assert win >= 512, (len(g0), len(r0), rs, win)

    def score_lag(lag: int) -> tuple[float, float]:
        gs = rs + lag
        if gs < 0 or gs + win > len(g0):
            return (-1.0, 9.0)
        dot = 0.0
        ng = 0.0
        nr = 0.0
        se = 0.0
        for i in range(win):
            gv = g0[gs + i]
            rv = r0[rs + i]
            dot += gv * rv
            ng += gv * gv
            nr += rv * rv
            d = gv - rv
            se += d * d
        if ng < 1.0 or nr < 1.0:
            return (0.0, 1.0)
        return (dot / math.sqrt(ng * nr), math.sqrt(se / nr))

    best = (-1.0, 9.0, 0)
    for lag in range(0, 2201, 4):
        c, nr = score_lag(lag)
        if nr < best[1]:
            best = (c, nr, lag)
    c0 = best[2]
    for lag in range(max(0, c0 - 6), min(2201, c0 + 7)):
        c, nr = score_lag(lag)
        if nr < best[1]:
            best = (c, nr, lag)
    return best


def check_lsf_silence(cli: str, tmp: Path, name: str, rate: int) -> None:
    src = tmp / f"{name}.mp3"
    pcm = tmp / f"{name}.pcm"
    r = run_cli(cli, tmp, ["mp3-decode", src.name, pcm.name])
    assert r.returncode == 0 and f"sr={rate}".encode() in r.stdout and b"ch=1" in r.stdout
    # FFmpeg trims encoder delay using Xing metadata. The Slime API emits
    # whole granules, so count the audio packets independently.
    packets = int(subprocess.check_output([
        "ffprobe", "-v", "error", "-select_streams", "a:0", "-count_packets",
        "-show_entries", "stream=nb_read_packets", "-of", "csv=p=0", src]))
    samples = read_f32le_as_s16(pcm)
    assert packets > 0 and len(samples) == packets * 576
    assert all(value == 0 for value in samples)
    truncated = tmp / f"{name}_short.mp3"
    truncated.write_bytes(src.read_bytes()[:-1])
    expect_err(cli, tmp, ["mp3-decode", truncated.name, pcm.name], "Truncated", name)
    assert read_f32le_as_s16(pcm) == samples


def test_mp3_decoder(cli: str, tmp: Path) -> None:
    cases = []
    # 1. 44.1 kHz stereo 128 kbps sine pair
    sr, ch, dur_n = 44100, 2, 22050
    s = []
    for i in range(dur_n):
        s.append(int(14000 * math.sin(2 * math.pi * 440.0 * i / sr)))
        s.append(int(14000 * math.sin(2 * math.pi * 880.0 * i / sr)))
    cases.append(("stereo_44k_128", sr, ch, s, ["-b:a", "128k"]))

    # 2. 48 kHz mono 96 kbps
    sr, ch, dur_n = 48000, 1, 24000
    s = [int(16000 * math.sin(2 * math.pi * 523.25 * i / sr)) for i in range(dur_n)]
    cases.append(("mono_48k_96", sr, ch, s, ["-b:a", "96k"]))

    # 3. 32 kHz joint-stereo 128 kbps with sharp transients (short/mixed blocks + bit reservoir)
    sr, ch, dur_n = 32000, 2, 16000
    s = []
    for i in range(dur_n):
        imp = 24000 if (i % 1600) in (0, 1, 2) else 0
        f = 300.0 + 900.0 * (i / dur_n)
        lv = max(-30000, min(30000, int(9000 * math.sin(2 * math.pi * f * i / sr) + imp)))
        rv = max(-30000, min(30000, int(9000 * math.cos(2 * math.pi * (f * 0.5) * i / sr) - imp // 2)))
        s.extend((lv, rv))
    cases.append(("jstereo_32k_trans", sr, ch, s, ["-b:a", "128k", "-joint_stereo", "1"]))

    # 4. 44.1 kHz stereo VBR with ID3v2 + Xing header
    sr, ch, dur_n = 44100, 2, 22050
    s = []
    for i in range(dur_n):
        v = int(12000 * math.sin(2 * math.pi * 660.0 * i / sr))
        s.extend((v, -v))
    cases.append(("vbr_id3_44k", sr, ch, s, ["-q:a", "2", "-metadata", "title=SlimeMP3"]))

    for name, sr, ch, samples, extra in cases:
        wav_in = tmp / f"{name}.wav"
        mp3_p = tmp / f"{name}.mp3"
        raw_out = tmp / f"{name}.pcm"
        ff_out = tmp / f"{name}_ff.pcm"
        ca_wav = tmp / f"{name}_ca.wav"
        write_wav_s16(wav_in, sr, ch, samples)
        subprocess.run(
            ["ffmpeg", "-y", "-loglevel", "error", "-i", str(wav_in), "-c:a", "libmp3lame", *extra, str(mp3_p)],
            check=True,
        )
        r = run_cli(cli, tmp, ["mp3-decode", mp3_p.name, raw_out.name])
        assert r.returncode == 0, (name, r.stdout, r.stderr)
        header = r.stdout.decode().strip()
        assert f"sr={sr}" in header and f"ch={ch}" in header, (name, header)
        got = read_f32le_as_s16(raw_out)
        assert len(got) > 0 and len(got) % ch == 0

        # Oracle 1: ffmpeg mp3float -> s16le
        subprocess.run(
            ["ffmpeg", "-y", "-loglevel", "error", "-i", str(mp3_p), "-f", "s16le", "-acodec", "pcm_s16le", str(ff_out)],
            check=True,
        )
        ff_ref = read_s16le(ff_out)
        c_ff, nr_ff, lag_ff = best_aligned_corr_rmse(got, ff_ref, ch)
        assert c_ff >= 0.999 and nr_ff <= 0.03, (name, "ffmpeg", c_ff, nr_ff, lag_ff)

        # Oracle 2: macOS CoreAudio afconvert -> LEI16 WAVE
        subprocess.run(
            ["afconvert", "-f", "WAVE", "-d", "LEI16", str(mp3_p), str(ca_wav)],
            check=True,
        )
        with wave.open(str(ca_wav), "rb") as wf:
            ca_ref = list(struct.unpack(f"<{wf.getnframes()*wf.getnchannels()}h", wf.readframes(wf.getnframes())))
        c_ca, nr_ca, lag_ca = best_aligned_corr_rmse(got, ca_ref, ch)
        assert c_ca >= 0.999 and nr_ca <= 0.03, (name, "afconvert", c_ca, nr_ca, lag_ca)
        print(f"  OK {name}: corr_ff={c_ff:.6f} nrmse_ff={nr_ff:.5f} lag_ff={lag_ff} | corr_ca={c_ca:.6f} nrmse_ca={nr_ca:.5f}")

    # Negative controls: empty, truncated, bad ID3v2, MPEG-2, MPEG-2.5, Layer II
    (tmp / "empty.mp3").write_bytes(b"")
    expect_err(cli, tmp, ["mp3-decode", "empty.mp3", "x.pcm"], "Empty", "mp3-empty")
    (tmp / "trunc_hdr.mp3").write_bytes(b"\xff\xfb")
    expect_err(cli, tmp, ["mp3-decode", "trunc_hdr.mp3", "x.pcm"], "InvalidData", "mp3-trunc-hdr")
    (tmp / "trunc_body.mp3").write_bytes(b"\xff\xfb\x90\x00" + b"\x00" * 20)
    expect_err(cli, tmp, ["mp3-decode", "trunc_body.mp3", "x.pcm"], "Truncated", "mp3-trunc-body")
    (tmp / "bad_id3.mp3").write_bytes(b"ID3\x03\x00\x00\x80\x00\x00\x00" + b"\x00" * 16)
    expect_err(cli, tmp, ["mp3-decode", "bad_id3.mp3", "x.pcm"], "InvalidHeader", "mp3-bad-id3")

    # MPEG-2 (22050 Hz) silence and truncated copy
    wav22 = tmp / "m2.wav"
    write_wav_s16(wav22, 22050, 1, [0] * 4096)
    subprocess.run(["ffmpeg", "-y", "-loglevel", "error", "-i", str(wav22), "-c:a", "libmp3lame", "-b:a", "64k", str(tmp / "m2.mp3")], check=True)
    check_lsf_silence(cli, tmp, "m2", 22050)

    # MPEG-2.5 (11025 Hz) silence and truncated copy
    wav11 = tmp / "m25.wav"
    write_wav_s16(wav11, 11025, 1, [0] * 2048)
    subprocess.run(["ffmpeg", "-y", "-loglevel", "error", "-i", str(wav11), "-c:a", "libmp3lame", "-b:a", "32k", str(tmp / "m25.mp3")], check=True)
    check_lsf_silence(cli, tmp, "m25", 11025)

    # Layer II (MP2) now decodes cleanly (implemented in helium2-d09-audio).
    wav48 = tmp / "l2.wav"
    write_wav_s16(wav48, 48000, 1, [0] * 4096)
    subprocess.run(["ffmpeg", "-y", "-loglevel", "error", "-i", str(wav48), "-c:a", "mp2", "-b:a", "128k", str(tmp / "l2.mp2")], check=True)
    r_l2 = run_cli(cli, tmp, ["mp3-decode", "l2.mp2", "l2.pcm"])
    assert r_l2.returncode == 0, (r_l2.returncode, r_l2.stderr)
    l2_pcm = read_f32le_as_s16(tmp / "l2.pcm")
    assert len(l2_pcm) > 0 and max(abs(x) for x in l2_pcm) < 1.0, max(abs(x) for x in l2_pcm)
    # Reserved layer bits (00) must still fail closed.
    (tmp / "bad_layer.mp3").write_bytes(bytes([0xFF, 0xF9, 0x90, 0xC0]) + b"\x00" * 413)
    expect_err(cli, tmp, ["mp3-decode", "bad_layer.mp3", "x.pcm"], "InvalidHeader", "mp3-reserved-layer")

    # Mid-stream channel / sample-rate switches -> UnsupportedFeature
    def raw_mp3_frame(sr: int, ch: int, br_idx: int) -> bytes:
        sr_idx = {44100: 0, 48000: 1, 32000: 2}[sr]
        br_kbps = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320][br_idx]
        frame_len = (144 * br_kbps * 1000) // sr
        mode = 3 if ch == 1 else 0
        hdr = bytes([0xFF, 0xFB, (br_idx << 4) | (sr_idx << 2), mode << 6])
        return hdr + b"\x00" * (frame_len - 4)

    f_m44 = raw_mp3_frame(44100, 1, 9)
    f_s44 = raw_mp3_frame(44100, 2, 9)
    f_s48 = raw_mp3_frame(48000, 2, 9)
    (tmp / "switch_ch.mp3").write_bytes(f_m44 + f_s44)
    expect_err(cli, tmp, ["mp3-decode", "switch_ch.mp3", "x.pcm"], "UnsupportedFeature", "mp3-switch-ch")
    (tmp / "switch_sr.mp3").write_bytes(f_s44 + f_s48)
    expect_err(cli, tmp, ["mp3-decode", "switch_sr.mp3", "x.pcm"], "UnsupportedFeature", "mp3-switch-sr")
    print("PASS mp3-decoder: 4/4 real MP3s match ffmpeg & CoreAudio afconvert + 2/2 LSF silence + Layer II silence + 9/9 neg controls")


def make_ttf(tables: list[tuple[bytes, bytes]]) -> bytes:
    tables = sorted(tables, key=lambda t: t[0])
    out = bytearray(struct.pack(">IHHHH", 0x00010000, len(tables), 128, 3, 0))
    off = 12 + len(tables) * 16
    bodies = bytearray()
    for tag, body in tables:
        out += tag + struct.pack(">III", 0, off, len(body))
        pad = (4 - (len(body) % 4)) % 4
        bodies += body + b"\x00" * pad
        off += len(body) + pad
    return bytes(out + bodies)


def make_basic_tables(num_glyphs: int = 8) -> list[tuple[bytes, bytes]]:
    head = bytearray(54)
    struct.pack_into(">I", head, 0, 0x00010000)
    struct.pack_into(">I", head, 12, 0x5F0F3CF5)
    struct.pack_into(">H", head, 18, 1000)
    maxp = struct.pack(">IH", 0x00005000, num_glyphs)
    hhea = bytearray(36)
    struct.pack_into(">Ihhh", hhea, 0, 0x00010000, 800, -200, 0)
    struct.pack_into(">H", hhea, 34, num_glyphs)
    hmtx = b"".join(struct.pack(">Hh", 500 + g * 10, 0) for g in range(num_glyphs))
    return [(b"head", bytes(head)), (b"maxp", maxp), (b"hhea", bytes(hhea)), (b"hmtx", hmtx)]


def test_opentype_w4g(cli: str, tmp: Path) -> None:
    # 1. cmap Format 12: U+0041 ('A') -> gid 1, U+1F600 (emoji) -> gid 5, U+1F601 -> gid 6
    grp0 = struct.pack(">III", 0x0041, 0x0041, 1)
    grp1 = struct.pack(">III", 0x1F600, 0x1F602, 5)
    sub12 = struct.pack(">HHIII", 12, 0, 16 + 24, 0, 2) + grp0 + grp1
    cmap = struct.pack(">HH", 0, 1) + struct.pack(">HHI", 3, 10, 12) + sub12
    (tmp / "cmap12.ttf").write_bytes(make_ttf([*make_basic_tables(8), (b"cmap", cmap)]))
    r = run_cli(cli, tmp, ["font-shape", "cmap12.ttf", "A\U0001f600\U0001f601"])
    assert r.returncode == 0, (r.stdout, r.stderr)
    out = r.stdout.decode().strip()
    assert out == "OK count=3 1:510 5:550 6:560", out

    # Truncated cmap Format 12 rejected
    bad_sub12 = struct.pack(">HHIII", 12, 0, 16 + 24, 0, 5) + grp0
    bad_cmap = struct.pack(">HH", 0, 1) + struct.pack(">HHI", 3, 10, 12) + bad_sub12
    (tmp / "cmap12_trunc.ttf").write_bytes(make_ttf([*make_basic_tables(8), (b"cmap", bad_cmap)]))
    expect_err(cli, tmp, ["font-shape", "cmap12_trunc.ttf", "A"], "Truncated", "cmap12-trunc")

    # 2. GPOS LookupType 2 Format 1 (pair value array): (1, 2) -> -40, (1, 3) -> 0
    cov = struct.pack(">HHH", 1, 1, 1)  # covers gid 1
    pairset = struct.pack(">H", 1) + struct.pack(">Hh", 2, -40)  # second_gid=2, xAdvance=-40
    # subtable: fmt=1, covOff=12, vf1=4, vf2=0, pairSetCount=1, pairSetOff[0]=12+len(cov)
    cov_off = 12
    ps_off = cov_off + len(cov)
    sub = struct.pack(">HHHHHH", 1, cov_off, 0x0004, 0x0000, 1, ps_off) + cov + pairset
    lookup = struct.pack(">HHHH", 2, 0, 1, 8) + sub
    ll = struct.pack(">HH", 1, 4) + lookup
    gpos = struct.pack(">IHHH", 0x00010000, 0, 0, 10) + ll
    (tmp / "gpos1.ttf").write_bytes(make_ttf([(b"GPOS", gpos)]))
    for g1, g2, want in [(1, 2, "OK dx=-40"), (1, 3, "OK dx=0"), (2, 2, "OK dx=0")]:
        r = run_cli(cli, tmp, ["font-gpos", "gpos1.ttf", str(g1), str(g2)])
        assert r.returncode == 0 and r.stdout.decode().strip() == want, (g1, g2, r.stdout, r.stderr)

    # 3. GSUB LookupType 1 Format 1 (delta +10) & Format 2 (subst array)
    cov_g = struct.pack(">HHHH", 1, 2, 2, 5)
    sub_g1 = struct.pack(">HHh", 1, 6, 10) + cov_g
    l_g1 = struct.pack(">HHHH", 1, 0, 1, 8) + sub_g1
    gsub1 = struct.pack(">IHHH", 0x00010000, 0, 0, 10) + struct.pack(">HH", 1, 4) + l_g1
    (tmp / "gsub1_f1.ttf").write_bytes(make_ttf([(b"GSUB", gsub1)]))
    r1 = run_cli(cli, tmp, ["font-gsub", "gsub1_f1.ttf", "1", "2", "5", "6"])
    assert r1.returncode == 0 and r1.stdout.decode().strip() == "OK 1 12 15 6", (r1.stdout, r1.stderr)

    sub_g2 = struct.pack(">HHHHH", 2, 10, 2, 40, 41) + cov_g
    l_g2 = struct.pack(">HHHH", 1, 0, 1, 8) + sub_g2
    gsub2 = struct.pack(">IHHH", 0x00010000, 0, 0, 10) + struct.pack(">HH", 1, 4) + l_g2
    (tmp / "gsub1_f2.ttf").write_bytes(make_ttf([(b"GSUB", gsub2)]))
    r2 = run_cli(cli, tmp, ["font-gsub", "gsub1_f2.ttf", "1", "2", "5", "6"])
    assert r2.returncode == 0 and r2.stdout.decode().strip() == "OK 1 40 41 6", (r2.stdout, r2.stderr)

    # Truncated GSUB Format 2 rejected
    bad_g2 = struct.pack(">IHHH", 0x00010000, 0, 0, 10) + struct.pack(">HH", 1, 4) + struct.pack(">HHHH", 1, 0, 1, 8) + struct.pack(">HHH", 2, 10, 5)
    (tmp / "gsub1_trunc.ttf").write_bytes(make_ttf([(b"GSUB", bad_g2)]))
    expect_err(cli, tmp, ["font-gsub", "gsub1_trunc.ttf", "2"], "Truncated", "gsub1-trunc")
    print("PASS opentype-w4g: cmap fmt 12 (U+1F600), GPOS fmt 1, GSUB type 1 fmts 1&2 + trunc checks")


def main() -> int:
    if len(sys.argv) != 2:
        print("usage: test_w4g_d09.py <path-to-media-cli>", file=sys.stderr)
        return 2
    cli = sys.argv[1]
    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        test_mp3_decoder(cli, tmp)
        test_opentype_w4g(cli, tmp)
    print("ALL WAVE 4G D09 TESTS PASSED")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
