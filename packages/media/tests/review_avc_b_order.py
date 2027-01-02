"""Compare cropped reference pictures with B frames at two reorder depths."""
from pathlib import Path
import sys
import subprocess
import tempfile
from test_d09_codecs_gpu import run_cli

ffmpeg = ["ffmpeg", "-v", "error", "-nostdin"]
cli = str(Path(sys.argv[1]).resolve())
for cabac in [0, 1]:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        opts = f"cabac={cabac}:bframes={cabac+2}:b-adapt=0:ref=5:scenecut=0:keyint=9:weightp=1:threads=1"
        subprocess.run(ffmpeg + ["-f", "lavfi", "-i", "testsrc2=size=94x66:rate=8",
                       "-frames:v", "23", "-c:v", "libx264", "-x264-params", opts,
                       "-f", "h264", "refresh.264"], check=True, cwd=root)
        reference = subprocess.check_output(ffmpeg + ["-i", "refresh.264", "-pix_fmt",
                                            "yuv420p", "-f", "rawvideo", "-"], cwd=root)
        result = run_cli(cli, root, ["h264-video", "refresh.264", "out.yuv"])
        assert result.returncode == 0, result
        got = (root / "out.yuv").read_bytes()
        size = 94*66*3//2
        assert len(got) == len(reference) == 23*size
        for i in range(23):
            assert got[i*size:(i+1)*size] == reference[i*size:(i+1)*size], (cabac, i)
