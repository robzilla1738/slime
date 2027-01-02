"""Real libvpx two-pass streams with hidden alternative reference pictures."""
from pathlib import Path
import subprocess
import sys
import tempfile

from test_vp9 import reference, run


def check(cli, root, source, frames):
    path = root / "altref.ivf"
    for stage in ("1", "2"):
        subprocess.run(["ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i", source,
                        "-frames:v", str(frames), "-c:v", "libvpx-vp9", "-threads", "1",
                        "-g", "40", "-crf", "32", "-b:v", "200k", "-pix_fmt", "yuv420p",
                        "-auto-alt-ref", "1", "-lag-in-frames", "16", "-pass", stage,
                        "-passlogfile", path, "-f", "ivf", "-y", path], check=True)
    data = path.read_bytes()
    pos = 32
    hidden = 0
    while pos < len(data):
        length = int.from_bytes(data[pos:pos+4], "little")
        pos += 12
        if (data[pos] & 6) == 4:
            hidden += 1
            assert data[pos+length-1] & 224 == 192
        pos += length
    assert pos == len(data) and hidden > 0
    for name, mode in [("ivf", "vp9-ivf"), ("webm", "webm-vp9")]:
        movie = root / ("altref." + name)
        if movie != path:
            subprocess.run(["ffmpeg", "-loglevel", "error", "-i", path, "-c:v", "copy", "-y", movie], check=True)
        want = reference(movie, "vp9")
        assert want == reference(movie, "libvpx-vp9")
        result = run(cli, root, movie.read_bytes(), mode)
        assert result.returncode == 0, (result, source)
        got = (root / "out.raw").read_bytes()
        assert want == got, (source, len(got), len(want),
                             next(((i, a, b) for i, (a, b) in enumerate(zip(got, want)) if a != b), None))
        print(source, mode, frames, "shown", hidden, "hidden")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        cli = Path(sys.argv[1]).resolve()
        check(cli, root, "testsrc2=size=128x96:rate=12", 30)
        check(cli, root, "testsrc=size=192x128:rate=12,scroll=h=0.015:v=0.011", 30)
