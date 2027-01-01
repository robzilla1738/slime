"""Compare libaom's variance adaptive quantization with the libdav1d decoder."""
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from PIL import Image
from test_av1_video import compare
from test_av1_lossless import run


def encode(root, speed, aq, quality):
    count = 9
    size = 176, 120
    rgb = subprocess.check_output(["ffmpeg", "-v", "error", "-f", "lavfi", "-i",
                                   "testsrc2=size=176x120", "-frames:v", str(count),
                                   "-pix_fmt", "rgb24", "-f", "rawvideo", "-"])
    n = size[0] * size[1] * 3
    images = [Image.frombytes("RGB", size, rgb[i*n:(i+1)*n]) for i in range(count)]
    clip = root / f"aq{aq}-{speed}.avif"
    images[0].save(clip, save_all=True, append_images=images[1:], codec="aom",
                   advanced={"aq-mode": str(aq)}, quality=quality, speed=speed)
    video = clip.with_suffix(".ivf")
    subprocess.run(["ffmpeg", "-v", "error", "-i", clip, "-map", "0:1",
                    "-c", "copy", video], check=True)
    trace = subprocess.run(["ffmpeg", "-i", video, "-c", "copy", "-bsf:v", "trace_headers",
                            "-f", "null", "-"], check=True, capture_output=True, text=True).stderr
    assert bool(re.search(r"segmentation_enabled\s+1 = 1", trace)) == bool(aq)
    if aq:
        assert re.search(r"feature_value\[0\]\[0\]\s+\d+ = -\d+", trace)
        assert re.search(r"feature_value\[7\]\[0\]\s+\d+ = [1-9]", trace)
        assert re.search(r"segmentation_update_map\s+0 = 0", trace)
        assert re.search(r"segmentation_update_data\s+0 = 0", trace)
    return video


def verify(cli, root):
    for speed, aq, quality in [(6, 0, 60), (6, 1, 60), (4, 1, 80), (2, 1, 37)]:
        video = encode(root, speed, aq, quality)
        compare(cli, video, "av1-ivf")
        print(video.name, "exact", flush=True)
        prior = (root / "out.raw").read_bytes()
        video.write_bytes(video.read_bytes()[:-8])
        assert run(cli, video, "av1-ivf").returncode == 1
        assert (root / "out.raw").read_bytes() == prior


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(sys.argv[1]).resolve(), Path(tmp))
