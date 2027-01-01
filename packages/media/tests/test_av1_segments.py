"""Compare libaom's variance adaptive quantization with the libdav1d decoder."""
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from PIL import Image
from test_av1_video import compare, obu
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


def filter_deltas(video):
    # Add a signed filter adjustment for every segment in the first frame.
    # Eight seven-bit fields per channel keep all following syntax aligned.
    trace = subprocess.run(["ffmpeg", "-i", video, "-c", "copy", "-bsf:v", "trace_headers",
                            "-f", "null", "-"], check=True, capture_output=True, text=True).stderr
    stream = video.read_bytes()
    packet = stream[44:44 + int.from_bytes(stream[32:36], "little")]
    assert packet.startswith(b"\x12\x00\x0a") and packet[3] < 128
    start = 4 + packet[3]
    assert packet[start] == 0x32
    header = int(re.search(r"(\d+)\s+show_existing_frame ", trace)[1])
    bits = "".join(f"{n:08b}" for n in packet[start:])
    for segment in reversed(range(8)):
        for channel in (4, 3, 2, 1):
            field = rf"(\d+)\s+feature_enabled\[{segment}\]\[{channel}\]"
            pos = int(re.search(field, trace)[1])
            assert bits[pos] == "0"
            change = 19 + segment if channel % 2 else -3
            bits = bits[:pos] + "1" + f"{change & 127:07b}" + bits[pos+1:]
    body = bytes(int(bits[i:i+8], 2) for i in range(header, len(bits), 8))
    path = video.with_suffix(".obu")
    path.write_bytes(packet[:start] + obu(6, body))
    return path


def verify(cli, root):
    for speed, aq, quality in [(6, 0, 60), (6, 1, 60), (4, 1, 80), (2, 1, 37)]:
        video = encode(root, speed, aq, quality)
        compare(cli, video, "av1-ivf")
        print(video.name, "exact", flush=True)
        prior = (root / "out.raw").read_bytes()
        if aq and speed == 6:
            filtered = filter_deltas(video)
            compare(cli, filtered, "av1-video")
            changed = (root / "out.raw").read_bytes()
            assert len(changed) * 9 == len(prior) and not prior.startswith(changed)
            prior = changed
        video.write_bytes(video.read_bytes()[:-8])
        assert run(cli, video, "av1-ivf").returncode == 1
        assert (root / "out.raw").read_bytes() == prior


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(sys.argv[1]).resolve(), Path(tmp))
