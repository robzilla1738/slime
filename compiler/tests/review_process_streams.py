"""Exercise the native driver with a diagnostic wrapper in a path with spaces."""
import os
from pathlib import Path
import subprocess
import tempfile


def verify(folder):
    source = folder / "example.slime"
    source.write_text('fn main() uses { Console } { println("control") }\n')
    binary = folder / "out"
    args = [os.environ["Z03_SLIMEC"], "build", source, "--rt",
            "compiler/rt/slime_selfhost_rt.c", "-o", binary]
    compiler = folder / "failing cc"
    compiler.write_text("#!/bin/sh\nprintf 'first line\\nsecond line'\nprintf 'last line' >&2\nexit 73\n")
    compiler.chmod(0o700)
    failure = subprocess.run(args, text=True, capture_output=True, timeout=20,
                             env=dict(os.environ, SLIMEC_CC=str(compiler)))
    assert failure.returncode == 1 and not binary.exists(), failure
    assert not failure.stdout, failure
    for phrase in ["status 73", "first line\nsecond line", "last line"]:
        assert failure.stderr.count(phrase) == 1, failure
    subprocess.run(args, check=True, timeout=20)
    assert subprocess.check_output([binary], timeout=10) == b"control\n"


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(dir=Path.cwd() / "target") as tmp:
        verify(Path(tmp))
