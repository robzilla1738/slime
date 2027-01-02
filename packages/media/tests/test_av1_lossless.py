"""Independent AV1 inverse-transform and prediction checks using libdav1d."""
import os
from pathlib import Path
import random
import subprocess
import sys
import tempfile

from PIL import Image


def encode(path, name, width, height, subsampling):
    rng = random.Random(42)
    image = Image.new("RGB", (width, height))
    for y in range(height):
        for x in range(width):
            v = rng.randrange(256)
            colors = [(255, 15, 0), (0, 0, 255), (20, 198, 80), (30, 20, 80),
                      (255, 255, 24), (34, 134, 219), (230, 90, 75), (93, 120, 147)]
            color = {
                "checker": (255, 0, 0) if (x//4 + y//4) % 2 else (0, 0, 255),
                "stripes": colors[((x//3 + 2*y//5) % 5)],
                "tiles": colors[(x//7 + y//6) % 8],
                "gray": (v, v, v),
                "noise": (rng.randrange(256), rng.randrange(256), rng.randrange(256)),
                "flat": (45, 22, 19),
                "gradient": ((7*x + 2*y) % 256, (5*y + 2*x) % 256, (3*x + 8*y) % 256),
            }[name]
            image.putpixel((x, y), color)
    image.save(path, quality=100, speed=6, subsampling=subsampling)


def run(cli, path, command):
    return subprocess.run([cli, command, path.name, "out.raw"], cwd=path.parent, capture_output=True,
                          env={**os.environ, "SLIME_GRANT_FS_ROOT": str(path.parent)}, timeout=20)


def check(cli, folder, kind, w, h, sub):
    path = folder / f"{kind}-{w}x{h}-{sub[-1]}.avif"
    encode(path, kind, w, h, sub)
    probe = run(cli, path, "avif-probe")
    assert probe.returncode == 0 and f"{w}x{h}".encode() in probe.stdout
    ff = ["ffmpeg", "-loglevel", "error", "-c:v", "libdav1d", "-i", str(path)]
    expected = subprocess.check_output(ff + ["-frames:v", "1", "-c:v", "rawvideo", "-f", "rawvideo", "-"])
    chroma = w*h if sub == "4:4:4" else ((w+1)//2)*((h+1)//2)
    assert len(expected) == w*h + 2*chroma
    obu = path.with_suffix(".obu")
    subprocess.run(ff + ["-c:v", "copy", "-f", "obu", str(obu)], check=True)
    result = run(cli, obu, "av1-still")
    assert result.returncode == 0, (path.name, result)
    actual = (folder / "out.raw").read_bytes()
    assert actual == expected, (path.name, len(actual), len(expected),
                                next((k for k, (a, b) in enumerate(zip(actual, expected)) if a != b), None))
    result = run(cli, path, "avif-decode")
    assert result.returncode == 0, (path.name, result)
    rgba = (folder / "out.raw").read_bytes()
    assert len(rgba) == w*h*4 and rgba[3::4] == bytes([255]) * (w*h)
    if sub == "4:4:4":
        with Image.open(path) as im:
            truth = im.convert("RGBA").tobytes()
        assert max(abs(x-y) for x, y in zip(rgba, truth)) <= 1
    print(path.name, len(actual), "planar bytes matched")


if __name__ == "__main__":
    cli = Path(sys.argv[1]).resolve()
    with tempfile.TemporaryDirectory() as tmp:
        for size in [("gray", 4, 4), ("noise", 8, 8), ("gradient", 16, 16), ("noise", 16, 16),
                     ("gray", 32, 32), ("gradient", 55, 33), ("gradient", 64, 64),
                     ("flat", 130, 70), ("flat", 24, 16), ("checker", 24, 24),
                     ("stripes", 31, 32), ("tiles", 83, 70)]:
            for sub in ("4:4:4", "4:2:0"):
                check(cli, Path(tmp), *size, sub)
