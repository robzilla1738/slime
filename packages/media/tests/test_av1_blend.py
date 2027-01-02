"""Exercise mixed spatial and motion-compensated predictors in SVT-AV1 output."""
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from test_av1_video import compare, run


def check(cli, folder, source, preset):
    path = folder / "blend.ivf"
    subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", source,
                    "-frames:v", "17", "-c:v", "libsvtav1", "-preset", str(preset),
                    "-crf", "34", "-g", "64", "-pix_fmt", "yuv420p", "-y", path],
                   capture_output=True, check=True)
    trace = subprocess.run(["ffmpeg", "-i", path, "-c:v", "copy", "-bsf:v", "trace_headers",
                            "-f", "null", "-"], capture_output=True, text=True, check=True).stderr
    if preset == 8:
        assert re.search(r"enable_interintra_compound\s+1 = 1", trace)
    compare(cli, path, "av1-ivf")
    output = folder / "out.raw"
    before = output.read_bytes()
    assert len(before) == 320 * 192 * 3 // 2 * 17
    path.write_bytes(path.read_bytes()[:-11])
    assert run(cli, path, "av1-ivf").returncode == 1 and output.read_bytes() == before
    print(source, preset, "exact")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        cli = Path(sys.argv[1]).resolve()
        folder = Path(tmp)
        check(cli, folder, "color=red:s=320x192", 10)
        check(cli, folder, "testsrc=s=320x192,scroll=h=0.015:v=0.011", 8)
        check(cli, folder, "smptebars=s=320x192,scroll=h=0.014:v=0.021", 8)
        check(cli, folder, "testsrc2=s=320x192:r=24", 8)
