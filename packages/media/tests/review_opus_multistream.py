"""Compare five channels of a 10ms multistream with independent noise inputs."""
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
    samples = array("h", (rng.randrange(-16000, 16000) for _ in range(50030)))
    if sys.byteorder != "little":
        samples.byteswap()
    cmd = ["ffmpeg", "-loglevel", "error"]
    subprocess.run([*cmd, "-f", "s16le", "-ar", "48000", "-ac", "5", "-channel_layout", "5.0", "-i", "-",
                    "-codec:a", "libopus", "-b:a", "384k", "-frame_duration", "10",
                    "noise.opus"], input=samples.tobytes(), cwd=root, check=True)
    expected = array("f", subprocess.check_output(
        [*cmd, "-i", "noise.opus", "-f", "f32le", "-"], cwd=root))
    result = run_cli(sys.argv[1], root, ["opus-decode", "noise.opus", "out"])
    assert result.returncode == 0, result.stderr
    actual = array("f", (root / "out").read_bytes())
    assert len(actual) == len(expected) == len(samples)
    # FFmpeg returns FL FR FC BL BR. Family 1 returns Vorbis FL FC FR BL BR.
    for ch, speaker in enumerate((0, 2, 1, 3, 4)):
        ref, got = expected[speaker::5], actual[ch::5]
        if sys.byteorder != "little":
            ref.byteswap()
            got.byteswap()
        error = (sum((x-y)**2 for x, y in zip(ref, got)) / sum(x*x for x in ref))**0.5
        print(ch, len(got), error)
        assert error < 3e-5
