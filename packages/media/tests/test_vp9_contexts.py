"""Serial VP9 context adaptation, including edge partitions and tile aggregation."""
from pathlib import Path
import sys
import tempfile

from test_vp9_video import check


def test(cli, folder):
    live = ["-lag-in-frames", "0", "-auto-alt-ref", "0", "-frame-parallel"]
    source = "testsrc2=size=132x94:rate=18"
    check(cli, folder, source, 5, [*live, "1"])
    print("frame-parallel control passed")
    serial = [*live, "0"]
    check(cli, folder, source, 25, serial)
    check(cli, folder, "testsrc2=size=128x72:rate=12", 7, [*serial, "-lossless", "1", "-crf", "0"])
    check(cli, folder, "testsrc2=size=526x318:rate=24", 6, [*serial, "-tile-columns", "1", "-tile-rows", "1"])


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        test(Path(sys.argv[1]).resolve(), Path(tmp))
