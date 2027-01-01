"""Check globally rotated picture sequences and inherited affine parameters."""
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from PIL import Image
from test_av1_video import compare


def encode(root, speed, angle, *, defaults=False):
    frames = 12 if defaults else 9
    source = f"testsrc2=size=176x120,rotate={angle}*n"
    rgb = subprocess.check_output(["ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i",
                                   source, "-frames:v", str(frames), "-pix_fmt", "rgb24",
                                   "-f", "rawvideo", "-"])
    n = 176 * 120 * 3
    images = [Image.frombytes("RGB", (176, 120), rgb[i*n:(i+1)*n]) for i in range(frames)]
    options = {"enable-obmc": "0", "enable-global-motion": "1", "enable-restoration": "0",
               "enable-warped-motion": "0", "enable-masked-comp": "1", "enable-dist-wtd-comp": "1"}
    prefix = "default" if defaults else "turn"
    clip = root / f"{prefix}{speed}-{angle}.avif"
    images[0].save(clip, save_all=True, append_images=images[1:], codec="aom", advanced={} if defaults else options,
                   quality=60, speed=speed)
    video = clip.with_suffix(".ivf")
    subprocess.run(["ffmpeg", "-loglevel", "error", "-i", clip, "-map", "0:1",
                    "-c", "copy", video], check=True)
    trace = subprocess.run(["ffmpeg", "-i", video, "-c", "copy", "-bsf:v", "trace_headers",
                            "-f", "null", "-"], check=True, capture_output=True, text=True).stderr
    count = len(re.findall(r"is_rot_zoom\[\d+\]\s+1 = 1", trace))
    if angle:
        assert count > 0
    print(video.name, count, "rot/zoom parameters", flush=True)
    return video


def verify(cli, root):
    for speed, angle in [(4, 0), (4, 0.01), (2, 0.01), (1, -0.01)]:
        video = encode(root, speed, angle)
        compare(cli, video, "av1-ivf")
    compare(cli, encode(root, 2, 0.01, defaults=True), "av1-ivf")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(sys.argv[1]).resolve(), Path(tmp))
