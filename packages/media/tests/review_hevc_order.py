"""Compare cropped reference pictures with B frames at two reorder depths."""
from pathlib import Path
import sys
import subprocess
import tempfile
from test_d09_codecs_gpu import run_cli

ffmpeg = ["ffmpeg", "-v", "error", "-nostdin"]
cli = str(Path(sys.argv[1]).resolve())
for depth in [2, 4]:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        opts = f"bframes={depth}:b-adapt=0:ref=4:scenecut=0:keyint=11:open-gop=0:pools=none:frame-threads=1:log-level=error"
        subprocess.run(ffmpeg + ["-f", "lavfi", "-i", "testsrc2=size=158x90:rate=8",
                       "-frames:v", "23", "-c:v", "libx265", "-x265-params", opts,
                       "-f", "hevc", "refresh.265"], check=True, cwd=root)
        reference = subprocess.check_output(ffmpeg + ["-i", "refresh.265", "-pix_fmt",
                                            "yuv420p", "-f", "rawvideo", "-"], cwd=root)
        result = run_cli(cli, root, ["hevc-video", "refresh.265", "out.yuv"])
        assert result.returncode == 0, result
        got = (root / "out.yuv").read_bytes()
        size = 158*90*3//2
        assert len(got) == len(reference) == 23*size
        for i in range(23):
            assert got[i*size:(i+1)*size] == reference[i*size:(i+1)*size], (depth, i)
