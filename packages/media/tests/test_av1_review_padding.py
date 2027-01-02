"""Round-trip non-aligned checkerboards separated by AV1 padding OBUs."""
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory


def ffmpeg(data, *args):
    return subprocess.run(
        ["ffmpeg", "-hide_banner", "-loglevel", "error", *args, "pipe:1"],
        input=data, stdout=subprocess.PIPE, check=True,
    ).stdout


def checkerboard(phase):
    width, height = 114, 78
    y = bytes(
        30 + 180 * (((i + phase) // 13 + j // 9) % 2)
        for j in range(height) for i in range(width)
    )
    frame = y + bytes([128]) * (width * height // 2)
    stream = ffmpeg(
        frame, "-f", "rawvideo", "-s", f"{width}x{height}", "-pix_fmt", "yuv420p",
        "-i", "pipe:0", "-frames:v", "1", "-c:v", "libsvtav1", "-preset", "10",
        "-crf", "24", "-g", "1", "-f", "obu",
    )
    pixels = ffmpeg(
        stream, "-f", "obu", "-c:v", "libdav1d", "-i", "pipe:0",
        "-pix_fmt", "yuv420p", "-f", "rawvideo",
    )
    assert len(pixels) == len(frame)
    return stream, pixels


def main(binary):
    # OBU_PADDING, LEB128 size 130, pad bytes and trailing bit.
    padding = bytes([0x7a, 0x82, 0x01]) + bytes(129) + b"\x80"
    first, a = checkerboard(0)
    second, b = checkerboard(7)
    assert a != b
    with TemporaryDirectory() as root:
        folder = Path(root).resolve()
        for name, stream, expected in (
            ("first", first, a),
            ("pair", first + padding + second + padding, a + b),
        ):
            (folder / "in.obu").write_bytes(stream)
            output = f"{name}.yuv"
            subprocess.run(
                [binary, "av1-video", "in.obu", output],
                cwd=folder, env=dict(os.environ, SLIME_GRANT_FS_ROOT=str(folder)), check=True,
            )
            result = (folder / output).read_bytes()
            assert result == expected, (name, len(result), len(expected))
            print(name, len(result), "planar bytes match")


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve())
