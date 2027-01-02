"""Compare stereo channels across short WebM clusters with independent noise inputs."""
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
    samples = array("h", (rng.randrange(-16000, 16000) for _ in range(29026)))
    if sys.byteorder != "little":
        samples.byteswap()
    cmd = ["ffmpeg", "-loglevel", "error"]
    subprocess.run([*cmd, "-f", "s16le", "-ar", "48000", "-ac", "2", "-i", "-",
                    "-codec:a", "libopus", "-b:a", "128k", "-frame_duration", "5", "-cluster_time_limit", "35",
                    "noise.webm"], input=samples.tobytes(), cwd=root, check=True)
    expected = array("f", subprocess.check_output(
        [*cmd, "-i", "noise.webm", "-f", "f32le", "-"], cwd=root))
    result = run_cli(sys.argv[1], root, ["webm-opus", "noise.webm", "out"])
    assert result.returncode == 0, result.stderr
    actual = array("f", (root / "out").read_bytes())
    assert len(actual) == len(expected) == len(samples)
    for ch in range(2):
        ref, got = expected[ch::2], actual[ch::2]
        if sys.byteorder != "little":
            ref.byteswap()
            got.byteswap()
        # FFmpeg emits unclipped floats. Slime's PCM contract saturates at unity.
        assert max(ref) > 1.0
        assert max(got) == 1.0 and min(got) >= -1.0
        ref = [min(1.0, max(-1.0, x)) for x in ref]
        error = (sum((x-y)**2 for x, y in zip(ref, got)) / sum(x*x for x in ref))**0.5
        print(ch, len(got), error)
        assert error < 3e-5
