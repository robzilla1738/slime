"""Check both projection signs and compound candidates on SVT-AV1 streams."""
from pathlib import Path
import sys
import tempfile

from test_av1_altref import check


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        cli = Path(sys.argv[1]).resolve()
        folder = Path(tmp)
        check(cli, folder, "testsrc2=s=176x112:r=24", 1, 10)
        check(cli, folder, "color=red:s=176x112:r=24", 17, 10)
        check(cli, folder, "testsrc2=s=176x112:r=24", 17, 10)
        check(cli, folder, "testsrc2=s=320x176:r=30", 17, 10)
        check(cli, folder, "testsrc=s=160x96,scroll=h=0.015:v=0.011", 17, 10)
