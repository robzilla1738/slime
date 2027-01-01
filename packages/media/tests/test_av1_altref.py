"""AV1 alternate-reference pictures and show-existing display order."""
from pathlib import Path
import re
import subprocess as sp
import sys
import tempfile

from test_av1_video import compare, run


def check(cli, folder, source, count, preset=11):
    path = folder / "clip.ivf"
    sp.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", source, "-frames:v", str(count),
            "-c:v", "libsvtav1", "-preset", str(preset), "-g", "64", "-crf", "31",
            "-pix_fmt", "yuv420p", "-y", path], check=True, capture_output=True)
    trace = sp.run(["ffmpeg", "-i", path, "-c:v", "copy", "-bsf:v", "trace_headers", "-f",
                    "null", "-"], text=True, capture_output=True, check=True).stderr
    if count > 1:
        for pattern in (r"show_frame\s+0 = 0", r"show_existing_frame\s+1 = 1", r"skip_mode_present\s+1 = 1"):
            assert re.search(pattern, trace), pattern
    if preset == 10 and count > 1:
        assert re.search(r"use_ref_frame_mvs\s+1 = 1", trace)
    raw = path.with_suffix(".obu")
    sp.run(["ffmpeg", "-v", "error", "-i", path, "-c:v", "copy", "-f", "obu", "-y", raw], check=True)
    compare(cli, raw, "av1-video")
    compare(cli, path, "av1-ivf")
    output = folder / "out.raw"
    before = output.read_bytes()
    width, height = map(int, re.search(r"s=(\d+)x(\d+)", source).groups())
    assert len(before) == width * height * 3 // 2 * count
    # A shown key frame is not showable again. The final bit terminates
    # an otherwise well-formed show-existing header that selects slot 0.
    raw.write_bytes(raw.read_bytes() + bytes([0x12, 0, 0x1a, 1, 0x88]))
    assert run(cli, raw, "av1-video").returncode != 0
    assert output.read_bytes() == before
    if count > 1:
        # Repeat the final valid show-existing header. Its reference
        # should still select the same reordered frame.
        original = raw.read_bytes()[:-5]
        assert original[-3:-1] == bytes([0x1a, 1]) and original[-1] >= 128
        raw.write_bytes(original + bytes([0x12, 0]) + original[-3:])
        assert run(cli, raw, "av1-video").returncode == 0
        assert output.read_bytes() == before + before[-(len(before) // count):]
    print(source, count, "exact")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        cli = Path(sys.argv[1]).resolve()
        folder = Path(tmp)
        check(cli, folder, "testsrc2=s=176x112:r=24", 1)
        check(cli, folder, "color=blue:s=176x112:r=24", 17)
        check(cli, folder, "testsrc2=s=176x112:r=24", 17)
        check(cli, folder, "testsrc2=s=176x112:r=24", 9)
        check(cli, folder, "testsrc2=s=320x176:r=30", 17)
        check(cli, folder, "testsrc=s=160x96,scroll=h=0.015:v=0.011", 17)
