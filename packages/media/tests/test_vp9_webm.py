"""Exercise VP9 WebM track selection, BlockGroups and bounded packet decoding."""
from pathlib import Path
import struct
import subprocess
import sys
import tempfile

from test_vp9 import reference, run
from test_vp9_video import encode


def element(kind, body):
    assert len(body) < 16383
    return bytes.fromhex(kind) + (0x4000 | len(body)).to_bytes(2, "big") + body


def cluster(packets, flags=0, codec=b"V_VP9", width=134, protection=False, hide=()):
    video = element("b0", bytes([width])) + element("ba", bytes([94]))
    entry = (element("d7", b"\x01") + element("83", b"\x01") + element("86", codec)
             + element("e0", video) + (element("6d80", b"") if protection else b""))
    tracks = element("1654ae6b", element("ae", entry))
    records = []
    for i, packet in enumerate(packets):
        body = struct.pack(">BhB", 0x81, i*80, flags | (8 if i in hide else 0)) + packet
        records.append(element("a0", element("a1", body)))
    # An unrecognized private element containing plausible block bytes is not a frame.
    private = element("ec", element("a3", b"\x81\x00\x00\x80junk"))
    return element("1a45dfa3", b"") + element("18538067", tracks + element("1f43b675", private + b"".join(records)))


def test(cli, folder):
    path = folder / "input.ivf"
    raw, packets = encode(path, "testsrc2=size=134x94:rate=12", 6, ["-lag-in-frames", "0"])
    want = reference(path, "vp9")
    assert want == reference(path, "libvpx-vp9")
    assert run(cli, folder, raw, "vp9-ivf").returncode == 0
    assert (folder / "out.raw").read_bytes() == want
    webm = folder / "video.webm"
    subprocess.run(["ffmpeg", "-loglevel", "error", "-i", path, "-f", "lavfi", "-i", "anullsrc",
                    "-map", "1:a", "-map", "0:v", "-c:v", "copy", "-c:a", "libopus", "-shortest",
                    "-cluster_time_limit", "90", webm], check=True)
    stream = webm.read_bytes()
    assert stream.index(b"A_OPUS") < stream.index(b"V_VP9")
    assert stream.count(bytes.fromhex("1f43b675")) > 1
    assert reference(webm, "vp9") == want
    for data in [stream, cluster(packets)]:
        result = run(cli, folder, data, "webm-vp9")
        assert result.returncode == 0, result
        assert (folder / "out.raw").read_bytes() == want
        assert run(cli, folder, data, "webm-vp8").returncode == 1
    # Keep the first key and third picture as references only. The remaining
    # predicted frames must be identical to the corresponding visible ones.
    assert run(cli, folder, cluster(packets, hide=(0, 2)), "webm-vp9").returncode == 0
    size = len(want)//6
    reduced = want[size:2*size] + want[3*size:]
    assert (folder / "out.raw").read_bytes() == reduced
    invalid = [cluster(packets, flags=8), stream[:-1], stream[:3], cluster(packets, flags=2), cluster(packets, width=132),
               cluster(packets, codec=b"V_VP8"), cluster(packets, protection=True),
               cluster(packets[1:]), cluster(packets[:-1] + [b""])]
    for data in invalid:
        assert run(cli, folder, data, "webm-vp9").returncode == 1
        assert (folder / "out.raw").read_bytes() == reduced


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        test(Path(sys.argv[1]).resolve(), Path(tmp))
