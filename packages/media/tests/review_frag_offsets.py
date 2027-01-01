"""Require matching playback when fragments start after a nonempty movie."""
from pathlib import Path
import subprocess
import sys
import tempfile

from test_d09_codecs_gpu import run_cli

with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    ff = ["ffmpeg", "-loglevel", "error"]
    subprocess.run([*ff, "-f", "lavfi", "-i", "testsrc2=size=96x64:rate=15",
                    "-frames:v", "17", "-c:v", "libx264", "-profile:v", "baseline",
                    "-g", "4", "-bf", "0", "-threads", "1", "plain.mp4"],
                   cwd=root, check=True)
    subprocess.run([*ff, "-i", "plain.mp4", "-c", "copy", "-movflags", "frag_keyframe",
                    "chunks.mp4"], cwd=root, check=True)
    data = (root / "chunks.mp4").read_bytes()
    assert data.count(b"moof") == 4 and data.index(b"mdat") < data.index(b"moof")
    for source in ["plain", "chunks"]:
        result = run_cli(sys.argv[1], root, ["mp4-h264", source+".mp4", source])
        assert result.returncode == 0, (result.stdout, result.stderr)
    pixels = (root / "plain").read_bytes()
    assert len(pixels) == 17*96*64*3//2, len(pixels)
    assert (root / "chunks").read_bytes() == pixels
