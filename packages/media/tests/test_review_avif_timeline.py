"""Equal total duration and frame count alone do not establish alpha sync."""
import os
from pathlib import Path
import re
import struct
import subprocess
import sys
import tempfile

from PIL import Image


def main(cli: Path) -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        source = root / "timing.avif"
        picture = root / "animation.rgba"
        frames = [Image.new("RGBA", (17, 9), (y, y, y, a))
                  for y, a in ((0, 255), (128, 0), (255, 127))]
        frames[0].save(source, save_all=True, append_images=frames[1:],
                       duration=[43, 125, 97], quality=100, speed=8, subsampling="4:4:4")

        def decode():
            return subprocess.run(
                [cli, "avif-sequence", source.name, picture.name], cwd=root,
                env=dict(os.environ, SLIME_GRANT_FS_ROOT=str(root)),
                capture_output=True, text=True, timeout=15,
            )

        valid = decode()
        assert valid.returncode == 0, (valid.stdout, valid.stderr)
        assert valid.stdout.strip() == "OK scale=1000 plays=0 43 125 97", valid.stdout
        assert picture.read_bytes() == b"".join(frame.tobytes() for frame in frames)

        # The second track runs 11 milliseconds ahead after frame one,
        # then catches back up. Both tracks still end exactly at 265 ms.
        original = source.read_bytes()
        timings = list(re.finditer(b"stts", original))
        assert len(timings) == 2
        pos = timings[1].start() + 12
        assert struct.unpack_from(">6I", original, pos) == (1, 43, 1, 125, 1, 97)
        shifted = bytearray(original)
        struct.pack_into(">4I", shifted, pos, 1, 32, 1, 136)
        source.write_bytes(shifted)
        invalid = decode()
        assert invalid.returncode == 1, (invalid.stdout, invalid.stderr)


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve())
