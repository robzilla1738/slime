"""Opposite motion on each side of a cropped, rotating picture."""
from pathlib import Path
import subprocess
import sys
import tempfile

from test_d09_codecs_gpu import run_cli


def review(cli):
    with tempfile.TemporaryDirectory() as folder:
        root = Path(folder)
        ff = ["ffmpeg", "-v", "error"]
        scene = (
            "testsrc2=s=320x240:r=20:d=1,split=2[a][b];"
            "[a]crop=160:240:0:0,rotate=0.08*sin(t*6)[left];"
            "[b]crop=160:240:160:0,rotate=-0.06*sin(t*5)[right];"
            "[left][right]hstack,crop=318:226:0:8"
        )
        subprocess.run(
            [*ff, "-f", "lavfi", "-i", scene, "-c:v", "libsvtav1", "-preset", "7",
             "-crf", "38", "motion.ivf"],
            cwd=root, check=True, capture_output=True,
        )
        pixels = subprocess.check_output(
            [*ff, "-c:v", "libdav1d", "-i", "motion.ivf", "-pix_fmt", "yuv420p",
             "-f", "rawvideo", "-"], cwd=root,
        )
        assert len(pixels) == 318 * 226 * 3 // 2 * 20
        result = run_cli(cli, root, ["av1-ivf", "motion.ivf", "decoded"])
        assert result.returncode == 0, result
        assert (root / "decoded").read_bytes() == pixels
        data = (root / "motion.ivf").read_bytes()
        (root / "cut.ivf").write_bytes(data[:-17])
        result = run_cli(cli, root, ["av1-ivf", "cut.ivf", "partial"])
        assert result.returncode == 1, result
        assert not (root / "partial").exists()


if __name__ == "__main__":
    review(sys.argv[1])
