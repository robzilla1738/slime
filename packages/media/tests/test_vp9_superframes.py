"""Superframe lengths and codec-level hidden references in fixed-size VP9."""
from pathlib import Path
import struct
import sys
import tempfile

from test_vp9 import make, reference, run


def pack(frames, width):
    marker = bytes([192 | ((width - 1) << 3) | (len(frames) - 1)])
    index = b"".join(len(frame).to_bytes(width, "little") for frame in frames)
    return b"".join(frames) + marker + index + marker


def packet(header, payload):
    return header + struct.pack("<IQ", len(payload), 0) + payload


def test(cli, root):
    path = root / "superframe.ivf"
    data = make(path, "16x16", 30, "color=red")
    want = reference(path, "vp9")
    assert run(cli, root, data, "vp9-ivf").returncode == 0
    assert (root / "out.raw").read_bytes() == want
    print("ordinary IVF keyframe exact")
    frame = data[44:]
    hidden = bytes([frame[0] & ~2]) + frame[1:]
    assert run(cli, root, hidden).returncode == 1
    for width in range(1, 5):
        for count in range(1, 9):
            frames = [frame] if count == 1 else [hidden] + [bytes([136 + i]) for i in range(count-1)]
            payload = pack(frames, width)
            stream = packet(data[:32], payload)
            if count == 2:
                path.write_bytes(stream)
                assert want == reference(path, "vp9") == reference(path, "libvpx-vp9")
            result = run(cli, root, stream, "vp9-ivf")
            assert result.returncode == 0, (width, count, result)
            assert (root / "out.raw").read_bytes() == want * max(1, count - 1)
    prior = (root / "out.raw").read_bytes()
    for bad in [hidden, pack([hidden], 1), pack([frame, b""], 1),
                payload[:-5] + bytes(4) + payload[-1:], payload[:-5] + b"\xff"*4 + payload[-1:],
                payload[:len(hidden)] + payload[len(hidden)+1:], payload[:-1] + bytes([192])]:
        assert run(cli, root, packet(data[:32], bad), "vp9-ivf").returncode == 1
        assert (root / "out.raw").read_bytes() == prior


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        test(Path(sys.argv[1]).resolve(), Path(tmp))
