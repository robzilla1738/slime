"""Profile 0 VP9 key pictures compared with two independent FFmpeg decoders."""
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile


def make(path, size, mode, source="testsrc2", frames=1):
    options = ["-lossless", "1"] if mode == 0 else ["-crf", str(mode), "-b:v", "0"]
    subprocess.run(["ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i", f"{source}:size={size}:rate=2"
                    if "=" in source else f"{source}=size={size}:rate=2", "-frames:v", str(frames), "-c:v",
                    "libvpx-vp9", "-pix_fmt", "yuv420p", "-threads", "1", "-g", "1",
                    "-speed", "4", *options, "-f", "ivf", "-y", path], check=True)
    data = path.read_bytes()
    assert data[:4] == b"DKIF" and data[8:12] == b"VP90"
    return data


def run(cli, folder, payload, mode="vp9-key"):
    (folder / "in.bin").write_bytes(payload)
    return subprocess.run([cli, mode, "in.bin", "out.raw"], cwd=folder, text=True, capture_output=True,
                          timeout=20, env={**os.environ, "SLIME_GRANT_FS_ROOT": str(folder)})


def reference(path, codec):
    return subprocess.check_output(["ffmpeg", "-loglevel", "error", "-c:v", codec, "-i", path,
                                    "-c:v", "rawvideo", "-f", "rawvideo", "-"])


def compare(cli, folder, size, mode, source, frames=1):
    path = folder / "reference.ivf"
    stream = make(path, size, mode, source, frames)
    ref = reference(path, "vp9")
    assert ref == reference(path, "libvpx-vp9")
    n = struct.unpack_from("<I", stream, 32)[0]
    payload = stream[44:44+n] if frames == 1 else stream
    result = run(cli, folder, payload, "vp9-key" if frames == 1 else "vp9-ivf")
    assert result.returncode == 0, (size, mode, source, result)
    raw = (folder / "out.raw").read_bytes()
    assert raw == ref, (size, mode, source, len(raw), len(ref),
                        next(((i, a, b) for i, (a, b) in enumerate(zip(raw, ref)) if a != b), None))
    return payload


def tiled(cli, folder):
    path = folder / "tiled.ivf"
    art = Path(__file__).resolve().parents[3] / "site/art/slime.jpg"
    for q in (0, 16, 44):
        options = ["-lossless", "1"] if q == 0 else ["-crf", str(q), "-b:v", "0"]
        subprocess.run(["ffmpeg", "-loglevel", "error", "-i", art, "-vf", "scale=526:318",
                        "-c:v", "libvpx-vp9", "-pix_fmt", "yuv420p", "-threads", "1",
                        "-speed", "3", "-tile-columns", "1", "-tile-rows", "1",
                        *options, "-f", "ivf", "-y", path], check=True)
        payload = path.read_bytes()[44:]
        raw = reference(path, "vp9")
        assert raw == reference(path, "libvpx-vp9")
        result = run(cli, folder, payload)
        assert result.returncode == 0, (q, result)
        assert raw == (folder / "out.raw").read_bytes()
        # First byte has profile 0, keyframe, show_frame, no previous map index.
        assert run(cli, folder, bytes([payload[0] | 4]) + payload[1:]).returncode == 1
        assert run(cli, folder, payload[:-len(payload)//4]).returncode == 1


def test(cli, folder):
    tiled(cli, folder)
    for q in (0, 28, 48):
        for size, source in [("16x16", "color=red"), ("64x64", "color=gray"),
                             ("32x32", "testsrc2"), ("64x64", "smptebars"),
                             ("134x94", "testsrc2"), ("128x128", "testsrc2"),
                             ("320x180", "testsrc2")]:
            payload = compare(cli, folder, size, q, source)
        for malformed in (payload[:2], payload[:9], payload[:len(payload)//2],
                          b"\x00" + payload[1:], payload[:1] + b"\x00" + payload[2:]):
            assert run(cli, folder, malformed).returncode == 1
        video = compare(cli, folder, "156x88", q, "testsrc2", 3)
        for malformed in (video[:39], video[:-1], video[:8] + b"VP80" + video[12:],
                          video[:24] + struct.pack("<I", 7) + video[28:]):
            assert run(cli, folder, malformed, "vp9-ivf").returncode == 1


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as temp:
        test(Path(sys.argv[1]).resolve(), Path(temp))
