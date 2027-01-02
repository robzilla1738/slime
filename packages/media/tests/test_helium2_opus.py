"""Helium v2 Opus tests: DTX/CNG, 1-byte TOC-only & 0-length VBR frames,
SILK/CELT/Hybrid waveform parity vs libopus, fast IMDCT regression coverage,
and fail-closed negative controls."""
import ctypes as ct
from ctypes.util import find_library
import math
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile

from test_opus_framing import page
from test_opus_silk import reference


def load_opus():
    path = find_library("opus") or "/opt/homebrew/lib/libopus.dylib"
    lib = ct.CDLL(path)
    lib.opus_encoder_create.argtypes = [ct.c_int, ct.c_int, ct.c_int, ct.POINTER(ct.c_int)]
    lib.opus_encoder_create.restype = ct.c_void_p
    lib.opus_encoder_destroy.argtypes = [ct.c_void_p]
    lib.opus_encoder_ctl.argtypes = [ct.c_void_p, ct.c_int]
    lib.opus_encode_float.argtypes = [
        ct.c_void_p, ct.POINTER(ct.c_float), ct.c_int, ct.POINTER(ct.c_ubyte), ct.c_int
    ]
    return lib


def build_ogg(head, tags, audio_pkts, frame_ticks):
    data = bytearray(page(head, 0, 2) + page(tags, 1, 0))
    granule = 0
    for i, pkt in enumerate(audio_pkts):
        granule += frame_ticks[i]
        flags = 4 if i == len(audio_pkts) - 1 else 0
        data.extend(page(pkt, i + 2, flags, granule))
    return bytes(data), granule


def pkt_ticks(pkt):
    cfg = pkt[0] >> 3
    if cfg < 12:
        dur = (480, 960, 1920, 2880)[cfg & 3]
    elif cfg < 16:
        dur = (480, 960)[cfg & 1]
    else:
        dur = (120, 240, 480, 960)[cfg & 3]
    code = pkt[0] & 3
    if code == 0:
        fc = 1
    elif code in (1, 2):
        fc = 2
    else:
        fc = pkt[1] & 0x3F
    return dur * fc


def encode_dtx_stream(rate, channels, app, bitrate, active_frames, quiet_frames, freq=440.0):
    lib = load_opus()
    err = ct.c_int()
    enc = lib.opus_encoder_create(rate, channels, app, ct.byref(err))
    assert err.value == 0 and enc
    try:
        assert lib.opus_encoder_ctl(enc, 4002, bitrate) == 0  # OPUS_SET_BITRATE
        assert lib.opus_encoder_ctl(enc, 4016, 1) == 0  # OPUS_SET_DTX
        frame_size = rate // 50  # 20 ms
        buf = (ct.c_ubyte * 1276)()
        audio = []
        for i in range(active_frames + quiet_frames):
            if i < active_frames:
                vals = []
                for j in range(frame_size):
                    t = (i * frame_size + j) / rate
                    for ch in range(channels):
                        f = freq * (1.0 if ch == 0 else 1.25)
                        vals.append(0.18 * math.sin(math.tau * f * t))
                samples = (ct.c_float * (frame_size * channels))(*vals)
            else:
                samples = (ct.c_float * (frame_size * channels))(*([0.0] * (frame_size * channels)))
            n = lib.opus_encode_float(
                enc, samples, frame_size, buf, len(buf)
            )
            assert n > 0, n
            audio.append(bytes(buf[:n]))
    finally:
        lib.opus_encoder_destroy(enc)
    return audio


def run_cli(cli, root, args):
    env = {**os.environ, "SLIME_GRANT_FS_ROOT": str(root)}
    return subprocess.run([str(cli), *args], cwd=root, env=env, capture_output=True)


def snr_db(expected, actual):
    err = sum((a - b) ** 2 for a, b in zip(expected, actual, strict=True))
    eng = sum(a * a for a in expected)
    return 10.0 * math.log10(eng / max(1e-20, err))


def check_all(cli, root):
    tags = b"OpusTags" + bytes(8)
    out = root / "out.f32"
    inp = root / "in.ogg"

    # 1. Real libopus SILK DTX stream (16 kHz mono, contains 1-byte TOC-only packets).
    silk_pkts = encode_dtx_stream(16000, 1, 2048, 16000, 12, 45)
    assert any(len(p) == 1 for p in silk_pkts), "expected 1-byte SILK DTX packets"
    head_s = b"OpusHead" + struct.pack("<BBHIhB", 1, 1, 0, 16000, 0, 0)
    ogg_s, gran_s = build_ogg(head_s, tags, silk_pkts, [pkt_ticks(p) for p in silk_pkts])
    ref_s = reference(ogg_s, 16000, 1, "silk")
    inp.write_bytes(ogg_s)
    r = run_cli(cli, root, ["opus-decode", inp.name, out.name])
    assert r.returncode == 0, r
    got_s = struct.unpack(f"<{len(ref_s)}f", out.read_bytes())
    assert all(math.isfinite(x) and -1.0 <= x <= 1.0 for x in got_s)
    s_snr = snr_db(ref_s, got_s)
    dtx_rms = math.sqrt(sum(x * x for x in got_s[-3200:]) / 3200.0)
    assert s_snr >= 28.0 and dtx_rms < 0.005, (s_snr, dtx_rms)
    print(f"PASS silk_dtx: 1B={sum(len(p)==1 for p in silk_pkts)} snr={s_snr:.2f}dB dtx_rms={dtx_rms:.6f}")

    # 2. Real libopus CELT DTX stream (48 kHz stereo, contains 1-byte TOC-only packets).
    celt_pkts = encode_dtx_stream(48000, 2, 2051, 96000, 12, 45)
    assert any(len(p) == 1 for p in celt_pkts), "expected 1-byte CELT DTX packets"
    head_c = b"OpusHead" + struct.pack("<BBHIhB", 1, 2, 0, 48000, 0, 0)
    ogg_c, gran_c = build_ogg(head_c, tags, celt_pkts, [pkt_ticks(p) for p in celt_pkts])
    ref_c = reference(ogg_c, 48000, 2, "celt")
    inp.write_bytes(ogg_c)
    r = run_cli(cli, root, ["opus-decode", inp.name, out.name])
    assert r.returncode == 0, r
    got_c = struct.unpack(f"<{len(ref_c)}f", out.read_bytes())
    assert all(math.isfinite(x) and -1.0 <= x <= 1.0 for x in got_c)
    c_snr = snr_db(ref_c, got_c)
    cdtx_rms = math.sqrt(sum(x * x for x in got_c[-19200:]) / 19200.0)
    assert c_snr >= 30.0 and cdtx_rms < 0.005, (c_snr, cdtx_rms)
    print(f"PASS celt_dtx: 1B={sum(len(p)==1 for p in celt_pkts)} snr={c_snr:.2f}dB dtx_rms={cdtx_rms:.6f}")

    # 3. Code-3 VBR 0-length frames and 1-byte payload (2-byte code-0) frames for SILK & CELT.
    head_m = b"OpusHead" + struct.pack("<BBHIhB", 1, 1, 0, 48000, 0, 0)
    special_pkts = [
        celt_pkts[0],               # active CELT
        bytes([0xF8]),              # 1-byte TOC-only CELT DTX (0-byte frame)
        bytes([0xFB, 0x82, 0x00]),  # code-3 VBR, 2 frames of 0 bytes each
        bytes([0xF8, 0xFF]),        # 2-byte code-0 (1-byte frame payload)
        bytes([0x48]),              # 1-byte TOC-only SILK WB DTX
        bytes([0x48, 0x00]),        # 2-byte code-0 SILK WB (1-byte payload)
    ]
    # Use matching mono TOC for celt_pkts[0] by encoding a short mono stream.
    mono_celt = encode_dtx_stream(48000, 1, 2051, 64000, 4, 2)
    special_pkts[0] = mono_celt[0]
    ogg_sp, _ = build_ogg(head_m, tags, special_pkts, [pkt_ticks(p) for p in special_pkts])
    inp.write_bytes(ogg_sp)
    r = run_cli(cli, root, ["opus-decode", inp.name, out.name])
    assert r.returncode == 0, r
    expected_samples = sum(pkt_ticks(p) for p in special_pkts)
    got_sp = struct.unpack(f"<{expected_samples}f", out.read_bytes())
    assert all(math.isfinite(x) and -1.0 <= x <= 1.0 for x in got_sp)
    print(f"PASS special_frames: {expected_samples} bounded samples")

    # 4. Real Hybrid DTX + active stream (48 kHz mono, 24 kbps VOIP triggers config 12..15).
    hyb_pkts = encode_dtx_stream(48000, 1, 2048, 28000, 15, 30, freq=520.0)
    configs = {p[0] >> 3 for p in hyb_pkts[:10]}
    assert any(12 <= c < 16 for c in configs), configs
    ogg_h, _ = build_ogg(head_m, tags, hyb_pkts, [pkt_ticks(p) for p in hyb_pkts])
    ref_h = reference(ogg_h, 48000, 1, "mixed")
    inp.write_bytes(ogg_h)
    r = run_cli(cli, root, ["opus-decode", inp.name, out.name])
    assert r.returncode == 0, r
    got_h = struct.unpack(f"<{len(ref_h)}f", out.read_bytes())
    assert all(math.isfinite(x) and -1.0 <= x <= 1.0 for x in got_h)
    h_snr = snr_db(ref_h, got_h)
    assert h_snr >= 25.0, h_snr
    print(f"PASS hybrid_dtx: configs={sorted(configs)} snr={h_snr:.2f}dB")

    # 5. Negative controls: truncated code-1/code-3 1-byte packets, bad CRC, limit exceeded.
    prior = out.read_bytes()
    for tag, bad_pkt in [
        ("code1_1b", bytes([0x49])),
        ("code2_1b", bytes([0x4A])),
        ("code3_1b", bytes([0x4B])),
        ("code3_0f", bytes([0x4B, 0x00])),
    ]:
        bad_ogg, _ = build_ogg(head_m, tags, [bad_pkt], [960])
        inp.write_bytes(bad_ogg)
        rb = run_cli(cli, root, ["opus-decode", inp.name, out.name])
        assert rb.returncode == 1 and b"ERR " in rb.stderr, (tag, rb)
        assert out.read_bytes() == prior
    # Tight sample limit on 1-byte DTX stream must fail LimitExceeded.
    inp.write_bytes(ogg_c)
    rl = run_cli(cli, root, ["opus-decode", inp.name, out.name, "100", "100", "400"])
    assert rl.returncode == 1 and b"LimitExceeded" in rl.stderr, rl
    assert out.read_bytes() == prior
    # Corrupt CRC must fail InvalidChecksum.
    corrupt = bytearray(ogg_c)
    corrupt[-1] ^= 0x01
    inp.write_bytes(bytes(corrupt))
    rc = run_cli(cli, root, ["opus-decode", inp.name, out.name])
    assert rc.returncode == 1 and b"InvalidChecksum" in rc.stderr, rc
    assert out.read_bytes() == prior
    print("PASS negative_controls (6 rejections, output preserved)")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        check_all(Path(sys.argv[1]).resolve(), Path(folder))
