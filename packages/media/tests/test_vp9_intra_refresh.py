"""A hidden intra-only picture can replace one slot without replacing a key."""
from pathlib import Path
import re
import struct
import subprocess
import sys
import tempfile

from test_vp9 import make, run, reference
from test_vp9_superframes import pack


def intra_only(path, frame, mask):
    # Reuse only the entropy partitions. Section 6.2 omits color_config for
    # Profile 0 intra_only and adds the three control bits and a refresh mask.
    trace = subprocess.run(["ffmpeg", "-i", path, "-c:v", "copy", "-bsf:v", "trace_headers",
                            "-f", "null", "-"], text=True, capture_output=True, check=True).stderr
    end = int(re.search(r"(\d+)\s+header_size_in_bytes", trace)[1]) + 16
    offset = (end + 7) // 8
    bits = "".join(f"{b:08b}" for b in frame[:offset])
    assert bits[:8] == "10000010"
    header = "10000100111" + bits[8:32] + f"{mask:08b}" + bits[36:end]
    header += "0" * (-len(header) % 8)
    return int(header, 2).to_bytes(len(header) // 8, "big") + frame[offset:]


def test(cli, root):
    path = root / "refresh.ivf"
    red = make(path, "64x48", 28, "color=red")
    first = reference(path, "vp9")
    assert run(cli, root, red, "vp9-ivf").returncode == 0
    assert (root / "out.raw").read_bytes() == first
    blue = make(path, "64x48", 28, "color=blue")
    second = reference(path, "vp9")
    hidden = intra_only(path, blue[44:], 8)
    assert first != second
    pair = pack([hidden, bytes([136])], 2)
    stream = red[:24] + struct.pack("<I", 3) + red[28:] + struct.pack("<IQ", len(pair), 1) + pair
    stream += struct.pack("<IQB", 1, 2, 139)
    path.write_bytes(stream)
    assert reference(path, "vp9") == reference(path, "libvpx-vp9") == first + first + second
    result = run(cli, root, stream, "vp9-ivf")
    assert result.returncode == 0, result
    assert (root / "out.raw").read_bytes() == first + first + second
    damaged = bytearray(stream)
    damaged[len(red)+14] ^= 1
    assert run(cli, root, damaged, "vp9-ivf").returncode == 1
    assert (root / "out.raw").read_bytes() == first + first + second

    # With no preceding keyframe, only the refreshed slot can be displayed.
    for display in [139, 136]:
        pair = pack([hidden, bytes([display])], 2)
        packet = blue[:32] + struct.pack("<IQ", len(pair), 0) + pair
        if display == 139:
            path.write_bytes(packet)
            assert reference(path, "vp9") == reference(path, "libvpx-vp9") == second
            assert run(cli, root, packet, "vp9-ivf").returncode == 0
        else:
            assert run(cli, root, packet, "vp9-ivf").returncode == 1
        assert (root / "out.raw").read_bytes() == second


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        test(Path(sys.argv[1]).resolve(), Path(tmp))
