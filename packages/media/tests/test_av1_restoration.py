"""Compare AV1 restoration across partial units and stripes against libdav1d."""
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from test_av1_quantized import run, sample


def check(cli, folder, kind, speed, w, h):
    path = folder / f"{kind}-{speed}-{w}.avif"
    sample(kind, w, h).save(path, quality=48, speed=speed, codec="aom", subsampling="4:2:0",
                            advanced={"enable-restoration": "1"})
    ff = ["ffmpeg", "-loglevel", "error", "-c:v", "libdav1d", "-i", str(path)]
    expected = subprocess.check_output(ff + ["-frames:v", "1", "-c:v", "rawvideo", "-f", "rawvideo", "-"])
    obu = path.with_suffix(".obu")
    subprocess.run(ff + ["-c:v", "copy", "-f", "obu", str(obu)], check=True)
    trace = subprocess.run(["ffmpeg", "-i", obu, "-c:v", "copy", "-bsf:v", "trace_headers",
                            "-f", "null", "-"], text=True, capture_output=True, check=True)
    filters = set(map(int, re.findall(r"lr_type.* = (\d)", trace.stderr))) - {0}
    result = run(cli, obu, "av1-still")
    assert result.returncode == 0, (path.name, filters, result)
    output = folder / "out.raw"
    actual = output.read_bytes()
    assert len(actual) == len(expected)
    assert actual == expected, (path.name, filters, next((i, a, b) for i, (a, b) in
                                                      enumerate(zip(actual, expected)) if a != b))
    assert run(cli, path, "avif-decode").returncode == 0
    pixels = output.read_bytes()
    assert len(pixels) == w * h * 4
    truncated = folder / "truncated.obu"
    truncated.write_bytes(obu.read_bytes()[:-1])
    assert run(cli, truncated, "av1-still").returncode != 0 and output.read_bytes() == pixels
    print(path.name, len(actual), "bytes matched, frame filters", filters)
    return filters


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        cli = Path(sys.argv[1]).resolve()
        folder = Path(tmp)
        check(cli, folder, "slime", 5, 322, 242)
        seen = set()
        for kind in ("slime", "harbor", "gradient", "noise"):
            seen.update(check(cli, folder, kind, 3, 322, 242))
        seen.update(check(cli, folder, "harbor", 3, 642, 482))
        assert {2, 3} <= seen, "fixture encoder must exercise Wiener and self-guided restoration"
