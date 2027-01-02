"""Check skinny, uneven AVIF alpha planes and incomplete final payloads."""
from pathlib import Path
from PIL import Image
import os
import subprocess
import sys
import tempfile


def check(executable):
    executable = Path(executable).resolve()
    with tempfile.TemporaryDirectory() as folder:
        opts = dict(cwd=folder, env={**os.environ, "SLIME_GRANT_FS_ROOT": folder}, timeout=10)
        for w, h in [(1, 39), (65, 1), (31, 33), (9, 129)]:
            src = Path(folder) / f"{w}x{h}.avif"
            dest = src.with_suffix(".rgba")
            alpha = bytes((i * 19 + (i // w) * 81) % 256 for i in range(w * h))
            data = b"".join(bytes((22, 22, 22, a)) for a in alpha)
            Image.frombytes("RGBA", (w, h), data).save(
                src, quality=100, speed=6, subsampling="4:4:4"
            )
            subprocess.run([executable, "avif-decode", src.name, dest.name], check=True, **opts)
            pixels = dest.read_bytes()
            assert len(pixels) == 4 * w * h
            assert pixels[3::4] == alpha
            src.write_bytes(src.read_bytes()[:-1])
            incomplete = subprocess.run([executable, "avif-decode", src.name, dest.name], **opts)
            assert incomplete.returncode == 1
            assert dest.read_bytes() == pixels


if __name__ == "__main__":
    check(sys.argv[1])
