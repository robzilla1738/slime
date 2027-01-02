"""Repeatable WAV smoke campaigns, including prefix replay and numeric bounds."""
import os
from pathlib import Path
import re
import subprocess
import tempfile
import wave


def review(mcli):
    with tempfile.TemporaryDirectory() as output:
        seed = Path(output) / "stereo.wav"
        with wave.open(str(seed), "wb") as stream:
            stream.setparams((2, 2, 11025, 512, "NONE", "not compressed"))
            stream.writeframes(bytes(range(256)) * 8)
        original = seed.read_bytes()

        def compare(rounds, number="18446744073709551615", valid=True):
            run = subprocess.run(
                [mcli, "fuzz-decode", seed.name, "wav", str(rounds), number],
                cwd=output, env=dict(os.environ, SLIME_GRANT_FS_ROOT=output),
                capture_output=True, text=True, timeout=15,
            )
            assert original == seed.read_bytes()
            assert list(Path(output).iterdir()) == [seed]
            if valid:
                assert run.returncode == 0, run
                counts = tuple(int(item) for item in re.findall(r"\d+", run.stdout)[-2:])
                assert len(counts) == 2 and sum(counts) == rounds, run
                return counts
            assert run.returncode > 0, run

        previous = (0, 0)
        for n in (1, 2, 3, 4, 5, 25, 97):
            current = compare(n)
            assert all(a <= b for a, b in zip(previous, current)), current
            previous = current
        assert compare(97) == previous and all(previous)
        for value in ("0", "-1", "18446744073709551616"):
            compare(3, value, valid=False)
            compare(value, valid=False)


if __name__ == "__main__":
    import sys
    review(str(Path(sys.argv[1]).resolve()))
