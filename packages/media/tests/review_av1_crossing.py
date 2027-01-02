"""Compare overlapping moving edges in a non-superblock-sized picture to dav1d."""
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
from PIL import Image, ImageDraw

WIDTH, HEIGHT = 144, 96


def scene(t):
    image = Image.new("RGB", (WIDTH, HEIGHT), (60, 60, 60))
    draw = ImageDraw.Draw(image)
    for x in range(-15, WIDTH, 17):
        draw.line((x, 4, x + 38, HEIGHT), fill=(100, 100, 100), width=3)
    first, second = 4 + 7 * t, WIDTH - 51 - 6 * t
    draw.rectangle((first, 21, first + 42, 56), fill=(165, 110, 75))
    draw.ellipse((second, 29, second + 36, 73), fill=(50, 100, 170))
    return image


def verify(binary, root, speed):
    frames = [scene(i) for i in range(13)]
    path = root / f"cross{speed}.avif"
    frames[0].save(
        path, save_all=True, append_images=frames[1:], codec="aom", speed=speed,
        quality=58, duration=50, advanced={
            "enable-obmc": "0", "enable-global-motion": "0", "enable-warped-motion": "0",
            "enable-masked-comp": "1", "enable-dist-wtd-comp": "1",
        },
    )
    stream = path.with_suffix(".ivf")
    ffmpeg = ["ffmpeg", "-hide_banner", "-loglevel", "error"]
    subprocess.run([*ffmpeg, "-i", path, "-map", "0:1", "-c", "copy", stream], check=True)
    expected = subprocess.check_output([
        *ffmpeg, "-c:v", "libdav1d", "-i", stream, "-fps_mode", "passthrough",
        "-pix_fmt", "yuv420p", "-f", "rawvideo", "pipe:1",
    ])
    size = WIDTH * HEIGHT * 3 // 2
    assert len(expected) == len(frames) * size
    output = path.with_suffix(".raw")
    subprocess.run(
        [binary, "av1-ivf", stream.name, output.name], cwd=root,
        env=dict(os.environ, SLIME_GRANT_FS_ROOT=str(root)), check=True,
    )
    actual = output.read_bytes()
    assert len(actual) == len(expected)
    for n in range(len(frames)):
        span = slice(n * size, (n + 1) * size)
        a, b = actual[span], expected[span]
        assert a == b, (speed, n, sum(x != y for x, y in zip(a, b)))
    print(speed, len(frames), len(actual), "planar bytes match")


if __name__ == "__main__":
    with TemporaryDirectory() as tmp:
        for speed in (0, 3):
            verify(Path(sys.argv[1]).resolve(), Path(tmp).resolve(), speed)
