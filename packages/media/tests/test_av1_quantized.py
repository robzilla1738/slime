"""Quantized AV1/AVIF pictures must agree with independent planar reconstruction."""
from pathlib import Path
import random
import subprocess
import sys
import tempfile

from PIL import Image
from test_av1_lossless import run


def sample(kind, w, h):
    pictures = {
        "slime": "site/art/slime.jpg",
        "harbor": "bench/asset_3d/harbor/golden/apple-m5-max-quay.png",
        "charts": "bench/ui_kit/golden/04-charts.png",
    }
    if kind in pictures:
        with Image.open(Path(__file__).resolve().parents[3] / pictures[kind]) as source:
            return source.convert("RGB").resize((w, h))
    if kind == "noise":
        return Image.frombytes("RGB", (w, h), random.Random(2).randbytes(w*h*3))
    image = Image.new("RGB", (w, h), (150, 40, 90))
    if kind == "gradient":
        for y in range(h):
            for x in range(w):
                image.putpixel((x, y), ((x * 7) % 256, (y * 8) % 256, (x + y) * 4 % 256))
    return image


def check(cli, folder, kind, w, h, quality, sub):
    name = f"{kind}-{w}x{h}-q{quality}-{sub[-1]}"
    path = folder / (name + ".avif")
    sample(kind, w, h).save(path, quality=quality, speed=6, subsampling=sub)
    assert run(cli, path, "avif-probe").returncode == 0
    ff = ["ffmpeg", "-loglevel", "error", "-c:v", "libdav1d", "-i", str(path)]
    expected = subprocess.check_output(ff + ["-frames:v", "1", "-c:v", "rawvideo", "-f", "rawvideo", "-"])
    obu = path.with_suffix(".obu")
    subprocess.run(ff + ["-c:v", "copy", "-f", "obu", str(obu)], check=True)
    result = run(cli, obu, "av1-still")
    assert result.returncode == 0, (name, result)
    actual = (folder / "out.raw").read_bytes()
    assert actual == expected, (name, len(actual), len(expected),
                                next((k, a, b) for k, (a, b) in enumerate(zip(actual, expected)) if a != b))
    result = run(cli, path, "avif-decode")
    assert result.returncode == 0, (name, result)
    rgba = (folder / "out.raw").read_bytes()
    assert len(rgba) == w*h*4 and rgba[3::4] == bytes([255]) * (w*h)
    if sub == "4:4:4":
        with Image.open(path) as decoded:
            truth = decoded.convert("RGBA").tobytes()
        assert max(abs(a-b) for a, b in zip(rgba, truth, strict=True)) <= 1
    print(name, len(actual), "planar bytes matched")


if __name__ == "__main__":
    cli = Path(sys.argv[1]).resolve()
    with tempfile.TemporaryDirectory() as tmp:
        for sub in ("4:2:0", "4:4:4"):
            for w, h in ((4, 4), (8, 8), (16, 16), (32, 32), (55, 33), (64, 64), (128, 72)):
                check(cli, Path(tmp), "flat", w, h, 70, sub)
            # The final chroma row needs reconstructed luma past the crop.
            for kind, w, h, q in (("gradient", 55, 33, 45), ("gradient", 128, 72, 70),
                                  ("noise", 55, 33, 90), ("noise", 32, 32, 95),
                                  ("noise", 128, 72, 42), ("gradient", 128, 128, 50)):
                check(cli, Path(tmp), kind, w, h, q, sub)
            for kind in ("noise", "gradient"):
                for w in (8, 16, 32):
                    check(cli, Path(tmp), kind, w, w, 70, sub)
        for kind in ("slime", "harbor"):
            for w, h, quality in ((64, 64, 75), (128, 96, 50), (216, 139, 68), (256, 256, 85)):
                check(cli, Path(tmp), kind, w, h, quality, "4:2:0")
        # Repeated labels use motion-compensated intra block copy.
        for w, h, quality in ((216, 139, 68), (256, 256, 85)):
            check(cli, Path(tmp), "charts", w, h, quality, "4:2:0")
        for kind, w, h, quality, sub in (
                ("charts", 480, 300, 100, "4:4:4"), ("charts", 480, 300, 75, "4:2:0"),
                ("slime", 512, 384, 68, "4:2:0"), ("harbor", 512, 384, 88, "4:4:4")):
            check(cli, Path(tmp), kind, w, h, quality, sub)
