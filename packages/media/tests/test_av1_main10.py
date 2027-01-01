"""Compare genuine 10-bit AV1 streams sample-for-sample against libdav1d."""
from pathlib import Path
import subprocess
import sys
import tempfile

from test_av1_video import compare, encode
from test_h264 import decode, ffmpeg


def verify(cli, path, count, mode="av1-main10"):
    target = path.with_suffix(".raw")
    result = decode(cli, path, target, mode)
    assert result.returncode == 0, (path.name, result)
    actual = target.read_bytes()
    expected = ffmpeg("-c:v", "libdav1d", "-i", path, "-fps_mode", "passthrough",
                      "-pix_fmt", "yuv420p10le", "-f", "rawvideo", "-")
    assert len(actual) == len(expected) == count * 194 * 126 * 3
    if actual != expected:
        pos = next(i for i, (a, b) in enumerate(zip(actual, expected)) if a != b)
        raise AssertionError((path.name, pos // 2, actual[pos:pos+8], expected[pos:pos+8],
                              sum(a != b for a, b in zip(actual, expected))))
    print(path.name, "exact", len(expected) // 2)
    return actual


def exercise(cli, root):
    control = root / "control.obu"
    encode(control, "128x96", 2)
    compare(cli, control, "av1-video")
    print("8-bit AV1 control exact")
    for name, source, count, group, options in [
        ("flat", "color=red", 1, 1, ""),
        ("intra", "testsrc2", 2, 1, "enable-cdef=0:enable-restoration=0"),
        ("filtered", "testsrc2", 3, 1, "enable-restoration=1"),
        ("inter", "testsrc2", 7, 32, "pred-struct=1"),
        ("hierarchy", "testsrc2", 13, 32, "enable-restoration=1"),
    ]:
        path = root / (name + ".obu")
        src = source + (":" if "=" in source else "=") + "size=194x126:rate=12,format=yuv420p10le"
        command = ["ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i", src,
                   "-frames:v", str(count), "-c:v", "libsvtav1", "-preset", "10",
                   "-pix_fmt", "yuv420p10le", "-crf", "32", "-g", str(group)]
        if options:
            command.extend(["-svtav1-params", options])
        subprocess.run([*command, "-f", "obu", path], capture_output=True, check=True)
        actual = verify(cli, path, count)
        if name == "inter":
            for ext, mode in [("ivf", "av1-ivf-main10"), ("webm", "webm-av1-main10"),
                              ("mp4", "mp4-av1-main10")]:
                container = root / ("video." + ext)
                ffmpeg("-i", path, "-c:v", "copy", container)
                assert verify(cli, container, count, mode) == actual
                if ext == "mp4":
                    assert verify(cli, container, count, "timed-av1-main10") == actual
        if count > 1:
            assert any(x & 3 for x in actual[::2])
    damaged = root / "damaged.obu"
    data = path.read_bytes()
    # A delimiter plus show_existing_frame can be exactly five bytes.
    # Removing both is a valid twelve-picture stream. Cutting one byte
    # leaves the declared length without its final payload byte.
    prefix = root / "prefix.obu"
    prefix.write_bytes(data[:-5])
    if data[-5:-1] == bytes([18, 0, 26, 1]):
        assert verify(cli, prefix, count - 1) == actual[:-194 * 126 * 3]
    else:
        assert decode(cli, prefix, root / "partial.raw", "av1-main10").returncode == 1
    damaged.write_bytes(data[:-1])
    target = root / "retain.raw"
    target.write_bytes(b"retain")
    for file, mode in [(damaged, "av1-main10"), (path, "av1-video"), (control, "av1-main10")]:
        assert decode(cli, file, target, mode).returncode == 1
        assert target.read_bytes() == b"retain"


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        exercise(str(Path(sys.argv[1]).resolve()), Path(folder))
