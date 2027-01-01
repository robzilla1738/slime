"""An odd number of frames with a repeated final picture."""
from pathlib import Path
import subprocess
import sys
import tempfile

from test_d09_codecs_gpu import run_cli

with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    ff = ["ffmpeg", "-loglevel", "error"]
    subprocess.run([*ff, "-f", "lavfi", "-i", "testsrc2=size=194x134:rate=20:duration=0.15",
                    "-vf", "tpad=stop_mode=clone:stop=6", "-t", "0.45", "-frames:v", "9",
                    "-c:v", "libsvtav1", "-preset", "11", "-crf", "40", "moving.ivf"],
                   cwd=root, check=True, stderr=subprocess.PIPE)
    ref = subprocess.check_output([*ff, "-c:v", "libdav1d", "-i", "moving.ivf",
                                   "-pix_fmt", "yuv420p", "-f", "rawvideo", "-"], cwd=root)
    res = run_cli(sys.argv[1], root, ["av1-ivf", "moving.ivf", "out"])
    assert res.returncode == 0, res
    assert (root/"out").read_bytes() == ref and len(ref) == 194*134*3//2*9
    (root/"cut.ivf").write_bytes((root/"moving.ivf").read_bytes()[:-7])
    assert run_cli(sys.argv[1], root, ["av1-ivf", "cut.ivf", "bad"]).returncode == 1
    assert not (root/"bad").exists()
