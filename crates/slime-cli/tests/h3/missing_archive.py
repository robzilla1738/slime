"""A parser-only SDK must name the absent native HTTP/3 archive."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

with tempfile.TemporaryDirectory() as temp:
    sdk = Path(temp)
    (sdk / "bin").mkdir()
    lib = sdk / "share/slime/lib"
    lib.mkdir(parents=True)
    cli = Path(shutil.copy(os.environ["SLIME_BIN"], sdk / "bin"))
    h3 = "slime_net_h3_ffi.lib" if os.name == "nt" else "libslime_net_h3_ffi.a"
    fixture = Path(__file__).with_name("denied.slime")
    out = subprocess.run([cli, "build", fixture, "--target", "native", "--offline", "-o", sdk / "out"],
                         text=True, capture_output=True, timeout=30)
    assert out.returncode != 0
    assert h3 in out.stderr, out.stderr
