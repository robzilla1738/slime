"""Exercise range tails, silent packets and all Hybrid and CELT configurations."""
import math
import os
from pathlib import Path
import random
import struct
import subprocess
import sys
import tempfile

from test_opus_framing import page


def check(cli, root):
    rng = random.Random(62187)
    head = b"OpusHead" + struct.pack("<BBHIhB", 1, 2, 0, 48000, 0, 0)
    prefix = page(head, 0, 2) + page(b"OpusTags" + bytes(8), 1, 0)
    path = root / "input.ogg"
    out = root / "out.f32"
    count = 0
    for config in range(12, 32):
        ticks = (480 << (config & 1)) if config < 16 else (120 << (config & 3))
        for payload in (bytes(2), b"\xff\xff", rng.randbytes(11), rng.randbytes(88), rng.randbytes(1275)):
            packet = bytes([config * 8 + 4]) + payload
            path.write_bytes(prefix + page(packet, 2, 4, ticks))
            env = {**os.environ, "SLIME_GRANT_FS_ROOT": str(root)}
            result = subprocess.run([cli, "opus-decode", path.name, out.name], cwd=root, env=env,
                                    timeout=10, capture_output=True)
            if result.returncode == 1:
                assert b"ERR InvalidData" in result.stderr, (config, result)
                assert config < 16 or payload != b"\xff\xff"
            else:
                assert result.returncode == 0, (config, len(payload), result)
                pcm = struct.unpack(f"<{ticks * 2}f", out.read_bytes())
                assert all(math.isfinite(x) and -1 <= x <= 1 for x in pcm)
                if config >= 16 and payload == b"\xff\xff":
                    assert not any(pcm)
            count += 1
    print(count, "range and output boundary cases passed")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        check(Path(sys.argv[1]).resolve(), Path(folder))
