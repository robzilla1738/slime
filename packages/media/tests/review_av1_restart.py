"""Exercise low-delay slot invalidation on a new coded sequence."""
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile

cli = Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory() as work:
    opts = dict(cwd=work, timeout=30, env={**os.environ, "SLIME_GRANT_FS_ROOT": work})
    for j, color in enumerate(["red", "blue"]):
        sp.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", f"color={color}:s=176x112:r=24",
                "-frames:v", "7", "-c:v", "libsvtav1", "-g", "64", "-preset", sys.argv[2],
                "-svtav1-params", "pred-struct=1:enable-restoration=0:enable-tf=0",
                "-crf", "30", f"{j}.ivf"], check=True, **opts)
    root = Path(work)
    first = bytearray((root/"0.ivf").read_bytes())
    first[24:28] = (14).to_bytes(4, "little")
    second = bytearray((root/"1.ivf").read_bytes()[32:])
    offset = 0
    for index in range(7, 14):
        second[offset+4:offset+12] = index.to_bytes(8,"little")
        offset += 12 + int.from_bytes(second[offset:offset+4], "little")
    assert offset == len(second)
    (root/"both.ivf").write_bytes(first+second)
    expected = sp.check_output(["ffmpeg", "-v", "error", "-c:v", "libdav1d", "-i", "both.ivf",
                                "-f", "rawvideo", "-"], **opts)
    assert len(expected) == 176*112*3*7
    assert expected[0] != expected[len(expected)//2]
    sp.run([cli, "av1-ivf", "both.ivf", "out"], check=True, **opts)
    assert (root/"out").read_bytes() == expected
