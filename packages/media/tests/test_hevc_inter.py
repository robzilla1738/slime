"""Compare real HEVC low-delay I/P sequences to FFmpeg sample for sample."""
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from test_h264 import decode, ffmpeg
from test_hevc import encode, compare
from test_mp4_video import compare as compare_index


def stream(path, source, frames, options):
    params = ("log-level=error:pools=none:frame-threads=1:wpp=0:keyint=30:open-gop=0:"
              "ref=1:bframes=0:scenecut=0:" + options)
    ffmpeg("-f", "lavfi", "-i", source, "-pix_fmt", "yuv420p", "-c:v", "libx265",
           "-x265-params", params, "-frames:v", str(frames), "-crf", "23", "-y", path)


def exercise(cli, root):
    intra = root / "intra.hevc"
    encode(intra, "testsrc2=size=64x64", 23, "")
    compare(cli, intra)
    off = "no-deblock=1:no-sao=1:temporal-mvp=0:weightp=0"
    for name, source, frames, options in [
        ("skip", "color=blue:size=48x48", 4, off),
        ("motion", "testsrc2=size=96x80", 4, off + ":ctu=32"),
        ("crop", "testsrc2=size=174x94:rate=12", 10, "tu-inter-depth=2"),
        ("scroll", "testsrc=size=148x96,scroll=h=0.017:v=0.013", 6, "rect=1:amp=1"),
        ("lossless", "testsrc2=size=194x126", 8, "lossless=1"),
        ("amp", "testsrc2=size=194x126", 8, "amp=1:rect=1:rd=5:merange=32"),
        ("fade", "testsrc2=size=128x96,fade=t=in:s=0:n=12", 14, "weightp=1"),
        ("refresh", "testsrc2=size=258x146", 10, "keyint=5:pools=2:wpp=1"),
    ]:
        path = root / (name + ".hevc")
        stream(path, source, frames, options)
        trace = subprocess.run(["ffmpeg", "-i", path, "-c:v", "copy", "-bsf:v", "trace_headers",
                                "-f", "null", "-"], text=True, capture_output=True, check=True).stderr
        assert re.search(r"slice_type\s+010 = 1", trace)
        if name == "fade":
            assert re.search(r"luma_weight_l0_flag\[0\]\s+1 = 1", trace)
        if name == "refresh":
            assert re.search(r"entropy_coding_sync_enabled_flag\s+1 = 1", trace)
        compare(cli, path)
    for tag in ("hvc1", "hev1"):
        movie = root / (tag + ".mp4")
        ffmpeg("-i", path, "-c:v", "copy", "-tag:v", tag, movie)
        compare_index(cli, movie, "mp4-hevc", path.with_suffix(".raw").read_bytes())
    data = path.read_bytes()
    # Missing reference and invalid POC progression must not replace output.
    positions = [m.start() for m in re.finditer(bytes([0, 0, 1, 2, 1]), data)]
    assert len(positions) >= 3
    idr = re.search(rb"\x00\x00\x01[\x26\x28]\x01", data).start()
    assert idr < positions[0]
    prior = root / "prior.raw"
    prior.write_bytes(b"prior")
    for payload in (data[:idr] + data[positions[0]:], data[:-12],
                    data[:positions[0]] + data[positions[1]:],
                    data[:positions[2]] + data[positions[1]:]):
        path.write_bytes(payload)
        assert decode(cli, path, prior, "hevc-video").returncode == 1
        assert prior.read_bytes() == b"prior"


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        exercise(Path(sys.argv[1]).resolve(), Path(tmp))
