"""Verify media timestamps, coded indices and reordered picture bytes independently."""
from pathlib import Path
import json
import subprocess
import sys
import tempfile

from test_h264 import ffmpeg, decode
from test_mp4_video import be, replace


def encode(path, codec, flags):
    params = {
        "h264": ["-c:v", "libx264", "-x264-params", "bframes=3:b-adapt=0:keyint=8"],
        "hevc": ["-c:v", "libx265", "-x265-params",
                 "bframes=2:b-adapt=0:keyint=8:log-level=error:pools=none"],
        "av1": ["-c:v", "libsvtav1", "-preset", "10", "-g", "8"],
    }
    subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "testsrc2=size=160x96:rate=12",
                    "-frames:v", "16", "-pix_fmt", "yuv420p", *params[codec],
                    "-video_track_timescale", "1200", *(["-movflags", flags] if flags else []), path],
                   capture_output=True, check=True)


def compare(cli, path, codec):
    packets = json.loads(subprocess.check_output([
        "ffprobe", "-v", "error", "-ignore_editlist", "1", "-select_streams", "v",
        "-show_entries", "packet=dts,pts,duration", "-of", "json", path]))["packets"]
    # FFmpeg moves DTS backwards for signed composition offsets. The API
    # exposes the media clock's original zero-based decoding timeline.
    expected = sorted((packet["pts"], i, packet["dts"] - packets[0]["dts"], packet["duration"])
                      for i, packet in enumerate(packets))
    assert len(expected) == 16
    if codec != "av1":
        assert [row[1] for row in expected] != list(range(16))
    decoder = "libdav1d" if codec == "av1" else codec
    raw = ffmpeg("-c:v", decoder, "-ignore_editlist", "1", "-i", path, "-fps_mode",
                 "passthrough", "-pix_fmt", "yuv420p", "-f", "rawvideo", "-")
    output = path.with_suffix(".yuv")
    result = decode(cli, path, output, f"timed-{codec}")
    assert result.returncode == 0, (path, result)
    values = result.stdout.decode().split()
    assert values[0] == "1200", values
    stamps = [tuple(map(int, x.split(":"))) for x in values[1:]]
    assert stamps == expected, (path, stamps, expected)
    assert output.read_bytes() == raw, path
    print(path.name, len(stamps), "timestamps and pictures exact", flush=True)


def verify(cli, root):
    normal = root / "normal.mp4"
    encode(normal, "h264", "")
    assert decode(cli, normal, root / "control.yuv", "mp4-h264").returncode == 0
    print("decode-order control passed", flush=True)
    compare(cli, normal, "h264")
    for name, codec, flags in [
        ("signed", "h264", "negative_cts_offsets"),
        ("fragment", "h264", "frag_keyframe+empty_moov+default_base_moof"),
        ("hevc", "hevc", ""),
        ("av1", "av1", ""),
    ]:
        path = root / (name + ".mp4")
        encode(path, codec, flags)
        compare(cli, path, codec)
    original = normal.read_bytes()
    frag = (root / "fragment.mp4").read_bytes()
    edits = [
        replace(original, original.index(b"ctts") + 12, be(0)),
        replace(original, original.index(b"stts") + 16, be(0)),
        replace(original, original.index(b"ctts") + 8, be(0xffffffff)),
        replace(original, original.index(b"mdhd") + 16, be(0)),
        replace(frag, frag.index(b"tfdt") + 8, b"\xff" * 8),
        replace(frag, frag.rindex(b"tfdt") + 8, bytes(8)),
    ]
    # The encoder's stream overrides initial av1C prediction tools only.
    # Reject profile or maximum-dimension changes even before frame zero.
    av1 = (root / "av1.mp4").read_bytes()
    config = av1.index(b"av1C") + 4
    assert av1[config+4] == 0x0a
    for offset in (config + 1, config + 11):
        bad = root / "invalid.mp4"
        bad.write_bytes(replace(av1, offset, bytes([av1[offset] ^ 1])))
        result = decode(cli, bad, root / "not-written.yuv", "timed-av1")
        assert result.returncode == 1 and b"ERR " in result.stderr, result
        assert not (root / "not-written.yuv").exists()
    prior = root / "prior.yuv"
    for body in edits:
        bad = root / "invalid.mp4"
        bad.write_bytes(body)
        prior.write_bytes(b"retained")
        result = decode(cli, bad, prior, "timed-h264")
        assert result.returncode == 1 and b"ERR " in result.stderr, result
        assert prior.read_bytes() == b"retained"


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(sys.argv[1]).resolve(), Path(tmp))
