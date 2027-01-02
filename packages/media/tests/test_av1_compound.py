"""Compare libaom inter frames, including filter deltas and masked prediction."""
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from PIL import Image
from test_av1_video import compare, encode


def encode_sequence(root, speed, masked, *, overlap=False):
    size = 176, 120
    count = 17
    rgb = subprocess.check_output(["ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i",
                                   "testsrc2=size=176x120", "-frames:v", str(count),
                                   "-pix_fmt", "rgb24", "-f", "rawvideo", "-"])
    n = size[0] * size[1] * 3
    images = [Image.frombytes("RGB", size, rgb[i*n:(i+1)*n]) for i in range(count)]
    options = {"enable-obmc": str(int(overlap)), "enable-global-motion": "0", "enable-restoration": "0",
               "enable-warped-motion": "0", "enable-masked-comp": str(int(masked)),
               "enable-dist-wtd-comp": "1"}
    clip = root / f"play{speed}.avif"
    images[0].save(clip, save_all=True, append_images=images[1:], codec="aom", advanced=options,
                   quality=60, speed=speed)
    video = clip.with_suffix(".ivf")
    subprocess.run(["ffmpeg", "-loglevel", "error", "-i", clip, "-map", "0:1",
                    "-c", "copy", video], check=True)
    trace = subprocess.run(["ffmpeg", "-i", video, "-c", "copy", "-bsf:v", "trace_headers",
                            "-f", "null", "-"], check=True, capture_output=True, text=True).stderr
    assert len(re.findall(r"loop_filter_delta_enabled\s+1 = 1", trace)) >= 2
    if masked:
        assert re.search(r"enable_masked_compound\s+1 = 1", trace)
        assert re.search(r"reference_select\s+1 = 1", trace)
    if overlap:
        assert re.search(r"is_motion_mode_switchable\s+1 = 1", trace)
    if speed == 0:
        assert re.search(r"enable_jnt_comp\s+1 = 1", trace)
    return video


def check(cli, root):
    source = root / "control.obu"
    encode(source, "176x120", 1)
    compare(cli, source, "av1-video")
    print("intra control exact", flush=True)
    for speed, mask in [(8, False), (6, True), (4, True), (2, True), (1, True), (0, True)]:
        video = encode_sequence(root, speed, mask)
        compare(cli, video, "av1-ivf")
        print(video.name, "exact", flush=True)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        check(Path(sys.argv[1]).resolve(), Path(tmp))
