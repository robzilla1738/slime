"""Check filter edges near stripe boundaries on a non-square synthetic frame."""
from pathlib import Path
import subprocess
import sys
import tempfile

from test_d09_codecs_gpu import run_cli

with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    ff = ["ffmpeg", "-loglevel", "error"]
    for height in [182, 186]:
        source = f"testsrc2=size=390x{height},noise=alls=7:all_seed=391"
        subprocess.run([*ff, "-y", "-f", "lavfi", "-i", source, "-frames:v", "1",
                        "-c:v", "libsvtav1", "-preset", "5", "-crf", "39",
                        "-svtav1-params", "enable-restoration=1", "-f", "obu", "frame.obu"],
                       cwd=root, stderr=subprocess.PIPE, check=True)
        ref = subprocess.check_output([*ff, "-c:v", "libdav1d", "-i", "frame.obu",
                                       "-pix_fmt", "yuv420p", "-f", "rawvideo", "-"], cwd=root)
        res = run_cli(sys.argv[1], root, ["av1-still", "frame.obu", "out"])
        assert res.returncode == 0, res
        pixels = (root / "out").read_bytes()
        assert pixels == ref and len(ref) == 390*height*3//2
        print(height, len(ref))
