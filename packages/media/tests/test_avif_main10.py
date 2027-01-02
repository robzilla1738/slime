"""Compare true 10-bit AVIF posters and clips against independent YCbCr conversions."""
from array import array
from pathlib import Path
import subprocess
import sys
import tempfile

from test_avif_grid import make_grid
from test_h264 import decode, ffmpeg

W, H = 122, 86
SIZE = W * H


def reference(path, full, kr, kb, count):
    planes = array("H", ffmpeg("-c:v", "libdav1d", "-i", path, "-map", f"0:{int(count > 1)}",
                              "-fps_mode", "passthrough", "-pix_fmt", "yuv420p10le",
                              "-f", "rawvideo", "-"))
    if sys.byteorder == "big":
        planes.byteswap()
    assert len(planes) == SIZE * count * 3 // 2 and any(v & 3 for v in planes)
    result = bytearray()
    for base in range(0, len(planes), SIZE * 3 // 2):
        for pixel in range(SIZE):
            chroma = base + SIZE + pixel // (2 * W) * (W // 2) + pixel % W // 2
            y = (planes[base + pixel] - (0 if full else 64)) / (1023 if full else 876)
            u = (planes[chroma] - 512) / (1023 if full else 896)
            v = (planes[chroma + SIZE // 4] - 512) / (1023 if full else 896)
            r, b = y + 2 * (1 - kr) * v, y + 2 * (1 - kb) * u
            g = (y - r * kr - b * kb) / (1 - kr - kb)
            result.extend(min(255, max(0, int(x * 255 + .5))) for x in (r, g, b))
            result.append(255)
    return result


def grid(cli, root):
    cells, samples = [], []
    out = root / "cell.raw"
    for i in range(4):
        cell = root / f"cell{i}.avif"
        source = f"testsrc2=size=64x64:rate=5,format=yuv420p10le,hue=h={90 * i}"
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", source, "-frames:v", "1",
                        "-c:v", "libsvtav1", "-preset", "10", "-pix_fmt", "yuv420p10le", cell],
                       capture_output=True, check=True)
        assert decode(cli, cell, out, "avif-decode").returncode == 0
        cells.append(cell.read_bytes())
        samples.append(out.read_bytes())
    image = root / "grid.avif"
    image.write_bytes(make_grid(cells, False, False, W, H))
    expected = bytearray()
    for y in range(H):
        for x in range(W):
            start = ((y % 64) * 64 + x % 64) * 4
            expected.extend(samples[(y // 64) * 2 + x // 64][start:start+4])
    result = decode(cli, image, out, "avif-decode")
    assert result.returncode == 0 and out.read_bytes() == expected, result
    print("four-cell 10-bit grid passed")


def exercise(cli, root):
    out = root / "result.raw"
    source = f"testsrc2=size={W}x{H}:rate=8"
    control = root / "control.avif"
    ffmpeg("-f", "lavfi", "-i", source, "-c:v", "libsvtav1", "-preset", "11",
           "-frames:v", "1", control)
    assert decode(cli, control, out, "avif-decode").returncode == 0
    assert out.stat().st_size == SIZE * 4
    print("8-bit control passed")
    for matrix, kr, kb, full, count in [
        ("smpte170m", .299, .114, False, 1),
        ("bt709", .2126, .0722, True, 4),
        ("bt2020nc", .2627, .0593, False, 5),
    ]:
        path = root / f"{matrix}.avif"
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", source + ",format=yuv420p10le",
                        "-c:v", "libsvtav1", "-preset", "10", "-crf", "28", "-frames:v", str(count),
                        "-color_range", "pc" if full else "tv", "-colorspace", matrix,
                        "-svtav1-params", "lp=2", "-loop", "3", path], check=True, capture_output=True)
        expected = reference(path, full, kr, kb, count)
        result = decode(cli, path, out, "avif-decode")
        assert result.returncode == 0, result
        assert out.read_bytes() == expected[:SIZE * 4]
        if count > 1:
            result = decode(cli, path, out, "avif-sequence")
            assert result.returncode == 0, result
            assert result.stdout.strip() == b"OK scale=16384 plays=3" + b" 2048" * count
            assert out.read_bytes() == expected
        print(matrix, count, "exact")
    malformed = bytearray(path.read_bytes())
    index = malformed.index(b"av1C") + 6
    assert malformed[index] & 64
    malformed[index] &= ~64
    damaged = root / "mismatch.avif"
    damaged.write_bytes(malformed)
    assert decode(cli, damaged, out, "avif-decode").returncode == 1
    assert out.read_bytes() == expected
    grid(cli, root)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        exercise(str(Path(sys.argv[1]).resolve()), Path(folder))
