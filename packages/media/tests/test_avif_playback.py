"""Timed AVIF clips from two independent muxers, including alpha."""
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile

from PIL import Image
from test_h264 import ffmpeg


def verify(cli, root):
    source = root / "clip.avif"
    output = root / "output.raw"

    def run(command="avif-sequence", cap=200, budget=4000000):
        return subprocess.run([cli, command, source.name, output.name, str(cap), str(budget)],
                              cwd=root, env={**os.environ, "SLIME_GRANT_FS_ROOT": str(root)},
                              capture_output=True)

    for plays in (0, 1, 3):
        ffmpeg("-y", "-f", "lavfi", "-i", "testsrc2=size=96x72:rate=8", "-frames:v", "6",
               "-c:v", "libsvtav1", "-preset", "11", "-crf", "31", "-svtav1-params", "lp=2",
               "-loop", str(plays), source)
        assert run("avif-decode").returncode == 0
        poster = output.read_bytes()
        assert len(poster) == 96 * 72 * 4
        print("static AVIF control passed", flush=True)
        result = run()
        assert result.returncode == 0, result
        assert result.stdout.strip() == f"OK scale=16384 plays={plays}".encode() + b" 2048"*6, result
        actual = output.read_bytes()
        assert actual[:len(poster)] == poster and len(actual) == 6 * len(poster)
        raw = ffmpeg("-i", source, "-map", "0:1", "-pix_fmt", "yuv420p", "-f", "rawvideo", "-")
        rgb = bytearray()
        size = 96 * 72
        assert len(raw) == size * 9
        for start in range(0, len(raw), size * 3 // 2):
            for i in range(size):
                j = start + size + i // 192 * 48 + (i % 96) // 2
                y = (raw[start + i] - 16) * 255 / 219
                u, v = raw[j] - 128, raw[j + size // 4] - 128
                values = (y + 1.596027 * v, y - .391762 * u - .812968 * v, y + 2.017232 * u)
                rgb.extend(min(255, max(0, round(x))) for x in values)
                rgb.append(255)
        assert max(abs(a-b) for a,b in zip(rgb, actual, strict=True)) <= 1

    for mode in ("RGB", "RGBA"):
        images = [Image.new(mode, (32, 24), (10 + i*25, 70, 90, 255-i*31)) for i in range(4)]
        images[0].save(source, save_all=True, append_images=images[1:], duration=[20, 100, 40, 80],
                       quality=100, speed=9, subsampling="4:4:4")
        with Image.open(source) as decoder:
            assert decoder.n_frames == 4
            expected = bytearray()
            for i in range(4):
                decoder.seek(i)
                expected += decoder.convert("RGBA").tobytes()
        result = run()
        assert result.returncode == 0, result
        assert result.stdout.strip() == b"OK scale=1000 plays=0 20 100 40 80"
        prior = output.read_bytes()
        assert prior[3::4] == expected[3::4]
        assert max(abs(a-b) for a,b in zip(expected, prior, strict=True)) <= 1
    for limit in (dict(cap=3), dict(budget=len(prior)-1)):
        assert run(**limit).returncode == 1
        assert output.read_bytes() == prior
    good = source.read_bytes()
    for marker, offset, value in [
        (b"auxl", 4, 23), (b"auxi", 8, 0), (b"stts", 12, 99),
        (b"stts", 16, 33), (b"mdhd", 24, 0), (b"elst", 8, 2),
        (b"stco", 12, 4), (b"av1C", 4, 0),
    ]:
        damaged = bytearray(good)
        struct.pack_into(">I", damaged, damaged.rindex(marker) + offset, value)
        source.write_bytes(damaged)
        result = run()
        assert result.returncode == 1 and b"ERR " in result.stderr, (marker, result)
        assert output.read_bytes() == prior


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory:
        verify(Path(sys.argv[1]).resolve(), Path(directory))
