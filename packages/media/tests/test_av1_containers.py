"""Same independent 8-bit AV1 pictures, with three different container layouts."""
from pathlib import Path
import struct
import subprocess
import sys
import tempfile

from test_av1_lossless import run
from test_av1_video import encode
from test_vp9_webm import element


def mux(source, target):
    subprocess.run(["ffmpeg", "-loglevel", "error", "-i", source, "-c:v", "copy",
                    "-cluster_time_limit", "1", "-y", target], check=True)


def compare(cli, path, cmd, expected):
    result = run(cli, path, cmd)
    assert result.returncode == 0, (cmd, result)
    assert (path.parent / "out.raw").read_bytes() == expected


def grouped(config, packets, width=128):
    video = element("b0", bytes([width])) + element("ba", bytes([96]))
    entry = (element("d7", b"\x01") + element("83", b"\x01") + element("86", b"V_AV1")
             + element("e0", video) + element("63a2", config))
    tracks = element("1654ae6b", element("ae", entry))
    groups = b"".join(element("a0", element("a1", struct.pack(">BhB", 0x81, i, 0) + payload))
                      for i, payload in enumerate(packets))
    return element("1a45dfa3", b"") + element("18538067", tracks + element("1f43b675", groups))


def test(cli, folder):
    source = folder / "keyframes.obu"
    encode(source, "128x96", 3, 1, 0)
    expected = subprocess.check_output(["ffmpeg", "-loglevel", "error", "-c:v", "libdav1d",
                                        "-i", source, "-fps_mode", "passthrough",
                                        "-c:v", "rawvideo", "-f", "rawvideo", "-"])
    assert len(expected) == 3*128*96*3//2
    compare(cli, source, "av1-video", expected)
    ivf, webm = folder / "pictures.ivf", folder / "pictures.webm"
    mux(source, ivf)
    mux(source, webm)
    compare(cli, ivf, "av1-ivf", expected)
    compare(cli, webm, "webm-av1", expected)
    data = ivf.read_bytes()
    frames = []
    pos = 32
    while pos < len(data):
        length = struct.unpack_from("<I", data, pos)[0]
        pos += 12
        frames.append(data[pos:pos+length])
        pos += length
    assert len(frames) == 3 and pos == len(data)
    assert all(frame[:3] == b"\x12\x00\x0a" for frame in frames)
    seq = frames[0][2:4+frames[0][3]]
    config = b"\x81\x00\x0c\x00" + seq
    # Strip every repeated sequence header. Only CodecPrivate carries it.
    without_seq = [frame[2+len(seq):] for frame in frames]
    private = folder / "grouped.webm"
    private.write_bytes(grouped(config, without_seq))
    compare(cli, private, "webm-av1", expected)
    for invalid in (grouped(config[:4], without_seq), grouped(config, without_seq, width=127),
                    grouped(config+seq, without_seq), grouped(b"\x80"+config[1:], without_seq),
                    grouped(config[:2]+b"\x00"+config[3:], without_seq),
                    grouped(config, without_seq[:1]+[b""]+without_seq[1:]), webm.read_bytes()[:-1]):
        private.write_bytes(invalid)
        assert run(cli, private, "webm-av1").returncode == 1
    for invalid in (data[:-1], data[:8]+b"VP90"+data[12:], data[:24]+b"\x04\x00\x00\x00"+data[28:],
                    data[:32]+b"\xff"*4+data[36:]):
        ivf.write_bytes(invalid)
        assert run(cli, ivf, "av1-ivf").returncode == 1
    assert (folder / "out.raw").read_bytes() == expected


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        test(Path(sys.argv[1]).resolve(), Path(tmp))
