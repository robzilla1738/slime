"""Moving noise crossing a bright region exercises quantization-map refresh."""
from pathlib import Path
import random
import subprocess
import sys
import tempfile

from PIL import Image

from test_d09_codecs_gpu import run_cli


def challenge(cli, root):
    rng = random.Random(91)
    width, height = 154, 118
    frames = []
    for n in range(11):
        frame = Image.new("RGB", (width, height), (222, 188, 73))
        x = (n * 17) % (width - 58)
        patch = Image.frombytes("RGB", (58, 73), rng.randbytes(58 * 73 * 3))
        frame.paste(patch, (x, 17))
        frames.append(frame)
    clip = root / "scene.avif"
    frames[0].save(clip, save_all=True, append_images=frames[1:], duration=75, codec="aom",
                   speed=5, quality=58, max_threads=1, advanced={"aq-mode": "1"})
    ff = ["ffmpeg", "-loglevel", "error"]
    subprocess.run([*ff, "-i", clip, "-map", "0:1", "-c:v", "copy", root / "scene.ivf"], check=True)
    trace = subprocess.run(["ffmpeg", "-loglevel", "info", "-i", root / "scene.ivf", "-c:v", "copy",
                            "-bsf:v", "trace_headers", "-f", "null", "-"], capture_output=True,
                           text=True, check=True)
    assert any("segmentation_enabled" in line and line.endswith("= 1")
               for line in trace.stderr.splitlines())
    reference = subprocess.check_output([*ff, "-c:v", "libdav1d", "-i", root / "scene.ivf",
                                         "-fps_mode", "passthrough", "-f", "rawvideo",
                                         "-pix_fmt", "yuv420p", "-"])
    assert len(reference) == width * height * 3 // 2 * len(frames)
    result = run_cli(cli, root, ["av1-ivf", "scene.ivf", "raw"])
    assert result.returncode == 0, result
    assert (root / "raw").read_bytes() == reference
    (root / "partial.ivf").write_bytes((root / "scene.ivf").read_bytes()[:-7])
    result = run_cli(cli, root, ["av1-ivf", "partial.ivf", "raw"])
    assert result.returncode == 1 and (root / "raw").read_bytes() == reference, result


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as work:
        challenge(sys.argv[1], Path(work))
