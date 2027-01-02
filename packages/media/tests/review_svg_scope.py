"""A later definition and two sibling uses with distinct inherited fills."""
from pathlib import Path
import tempfile
import os
import subprocess
import sys

binary = Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory() as work:
    root = Path(work)
    (root / "doc.svg").write_text("""<svg xmlns="http://www.w3.org/2000/svg" width="12" height="6">
    <g fill="#ff0000"><use href="#tile" x="1" y="2"/></g>
    <g fill="#00ff00"><use href="#tile" x="8" y="2"/></g>
    <defs><rect id="tile" width="3" height="2"/></defs>
    </svg>""")
    subprocess.run([binary, "svg-render", "doc.svg", "rgba"], cwd=root,
                    env={**os.environ, "SLIME_GRANT_FS_ROOT":work}, check=True, timeout=10)
    data = (root / "rgba").read_bytes()
    assert len(data) == 12*6*4
    for y in range(6):
        for x in range(12):
            at = 4*(12*y+x)
            expected = bytes(4)
            if y in (2, 3):
                if 1 <= x <= 3:
                    expected = bytes([255,0,0,255])
                if 8 <= x <= 10:
                    expected = bytes([0,255,0,255])
            assert data[at:at+4] == expected, (x,y,data[at:at+4])
