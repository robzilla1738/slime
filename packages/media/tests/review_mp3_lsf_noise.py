"""Compare both channels of a low-rate stream with independent noise inputs."""
from array import array
from pathlib import Path
from random import Random
import subprocess
import sys
import tempfile

from test_d09_codecs_gpu import run_cli

rng = Random(137)
with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    samples = array("h", (rng.randrange(-16000, 16000) for _ in range(13970)))
    if sys.byteorder != "little":
        samples.byteswap()
    cmd = ["ffmpeg", "-loglevel", "error"]
    subprocess.run([*cmd, "-f", "s16le", "-ar", "12000", "-ac", "2", "-i", "-",
                    "-codec:a", "libmp3lame", "-b:a", "48k", "-write_xing", "0",
                    "noise.mp3"], input=samples.tobytes(), cwd=root, check=True)
    expected = array("f", subprocess.check_output(
        [*cmd, "-i", "noise.mp3", "-f", "f32le", "-"], cwd=root))
    result = run_cli(sys.argv[1], root, ["mp3-decode", "noise.mp3", "out"])
    assert result.returncode == 0, result.stderr
    actual = array("f", (root / "out").read_bytes())
    assert len(actual) == len(expected) > len(samples)
    for ch in range(2):
        ref, got = expected[ch::2], actual[ch::2]
        if sys.byteorder != "little":
            ref.byteswap()
            got.byteswap()
        error = (sum((x-y)**2 for x, y in zip(ref, got)) / sum(x*x for x in ref))**0.5
        print(ch, len(got), error)
        assert error < 1e-5
