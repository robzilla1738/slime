"""Three uneven HEVC row slices in a cropped motion sequence."""
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from test_d09_codecs_gpu import run_cli


def challenge(root, cli):
    ff = ["ffmpeg", "-loglevel", "error"]
    options = ("log-level=error:frame-threads=1:pools=2:bframes=2:ref=2:keyint=15:"
               "scenecut=0:b-adapt=0:ctu=32:scaling-list=default:slices=3:wpp=1")
    clip = root / "rows.hevc"
    subprocess.run([*ff, "-f", "lavfi", "-i", "testsrc2=s=208x194:r=14,vflip",
                    "-frames:v", "9", "-pix_fmt", "yuv420p", "-c:v", "libx265",
                    "-x265-params", options, "-crf", "28", clip], check=True)
    reference = subprocess.check_output([*ff, "-i", clip, "-fps_mode", "passthrough",
                                         "-pix_fmt", "yuv420p", "-f", "rawvideo", "-"])
    assert len(reference) == 208 * 194 * 3 // 2 * 9
    source = clip.read_bytes()
    units = [m.start() for m in re.finditer(b"\\x00\\x00\\x00?\\x01", source)
             if (source[m.end()] >> 1) & 63 < 32]
    assert len(units) == 27, units
    result = run_cli(cli, root, ["hevc-video", clip.name, "planes"])
    assert result.returncode == 0, result
    assert (root / "planes").read_bytes() == reference
    for missing in (1, 9, 20, 26):
        end = units[missing + 1] if missing < 26 else len(source)
        clip.write_bytes(source[:units[missing]] + source[end:])
        result = run_cli(cli, root, ["hevc-video", clip.name, "planes"])
        assert result.returncode == 1, (missing, result)
        assert (root / "planes").read_bytes() == reference


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as work:
        challenge(Path(work), sys.argv[1])
