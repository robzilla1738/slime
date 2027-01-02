"""Compare overlapping AV1 motion predictions in streams with multiple references."""
from pathlib import Path
import sys
import tempfile

from test_av1_compound import encode_sequence
from test_av1_video import compare
from test_av1_lossless import run


def verify(cli, root):
    for speed in [4, 1, 0]:
        clip = encode_sequence(root, speed, True, overlap=True)
        compare(cli, clip, "av1-ivf")
        print(clip.name, "exact", flush=True)
        truncated = clip.with_name("truncated.ivf")
        truncated.write_bytes(clip.read_bytes()[:-1])
        result = run(cli, truncated, "av1-ivf")
        assert result.returncode == 1 and b"ERR " in result.stderr, result


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(sys.argv[1]).resolve(), Path(tmp))
