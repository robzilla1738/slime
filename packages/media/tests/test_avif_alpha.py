"""Lossless alpha item relationships, pixel values and damaged input."""
from pathlib import Path
import random
import sys
import tempfile

from PIL import Image
from test_av1_lossless import run


def check(cli, folder, w, h):
    path = folder / "with-alpha.avif"
    source = random.Random(83).randbytes(4 * w * h)
    image = Image.frombytes("RGBA", (w, h), source)
    image.save(path, quality=100, speed=6, subsampling="4:4:4")
    with Image.open(path) as decoded:
        truth = decoded.convert("RGBA").tobytes()
    assert truth[3::4] == source[3::4]
    assert run(cli, path, "avif-probe").returncode == 0
    result = run(cli, path, "avif-decode")
    assert result.returncode == 0, result
    actual = (folder / "out.raw").read_bytes()
    assert actual[3::4] == source[3::4]
    assert max(abs(a - b) for a, b in zip(actual, truth, strict=True)) <= 1
    print(f"{w}x{h} exact alpha and RGB within one step")
    data = path.read_bytes()
    for name, offset in (
        ("alpha reference", data.index(b"auxl") + 9),
        ("alpha role", data.index(b"auxiliary:alpha") + 10),
        ("alpha property", data.index(b"mdat") - 5),
        ("primary width", data.index(b"ispe") + 11),
        ("alpha OBU reserved bit", data.index(b"mdat") + 4),
    ):
        bad = folder / "mutated.avif"
        bad.write_bytes(data[:offset] + bytes([data[offset] ^ 1]) + data[offset+1:])
        result = run(cli, bad, "avif-decode")
        assert result.returncode == 1, (name, result)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        for dimensions in ((16, 24), (25, 33), (70, 32)):
            check(Path(sys.argv[1]).resolve(), Path(tmp), *dimensions)
