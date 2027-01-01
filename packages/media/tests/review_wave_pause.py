"""Check a three-sample telephony clip with extra chunks and nonzero pad."""
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile


def chunk(tag, data):
    return tag + struct.pack("<I", len(data)) + data + b"\xab" * (len(data) % 2)


cli = Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    for tag, payload, samples in [(6, b"\x55\xd5\x2a", (-8, 8, -32256)),
                                  (7, b"\x7f\xff\x00", (0, 0, -32124))]:
        fmt = struct.pack("<HHIIHHH", tag, 1, 8000, 8000, 1, 8, 0)
        body = (b"WAVE" + chunk(b"fmt ", fmt) + chunk(b"JUNK", b"x")
                + chunk(b"fact", struct.pack("<I", 3)) + chunk(b"data", payload))
        (root / "call.wav").write_bytes(chunk(b"RIFF", body))
        result = subprocess.run([cli, "wav-decode", "call.wav", "out"], cwd=root,
                                capture_output=True, env={**os.environ, "SLIME_GRANT_FS_ROOT": tmp})
        assert result.returncode == 0, result
        assert (root / "out").read_bytes() == struct.pack("<3f", *(s/32768 for s in samples))
