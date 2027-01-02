"""A child owns its process group and separate pipes even with stdin closed."""
import os
from pathlib import Path
import subprocess
import tempfile


def verify(folder):
    source = folder / "sample.slime"
    source.write_text('fn main() { }\n')
    driver = os.environ["Z03_SLIMEC"]
    wrapper = folder / "group witness"
    wrapper.write_text("""#!/usr/bin/env python3
import os, sys
if os.getpgrp() != os.getpid():
    sys.exit(81)
if sys.stdin.buffer.read(1) != b"":
    sys.exit(82)
print("group leader stdout")
print("group leader stderr", file=sys.stderr)
sys.exit(127)
""")
    wrapper.chmod(0o700)
    argv = [driver, "build", source, "--rt", "compiler/rt/slime_selfhost_rt.c",
            "-o", folder / "sample"]
    for mode in ("", "exec 0<&-"):
        cmd = ["/bin/sh", "-c", mode + '\nexec "$@"', "driver", *argv]
        result = subprocess.run(cmd, text=True, capture_output=True, timeout=20,
                                env=dict(os.environ, SLIMEC_CC=str(wrapper)))
        assert result.returncode == 1 and not result.stdout, result
        for phrase in ("status 127", "group leader stdout", "group leader stderr"):
            assert result.stderr.count(phrase) == 1, result


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(dir=Path.cwd() / "target") as tmp:
        verify(Path(tmp))
