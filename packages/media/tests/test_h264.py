"""Compare safe Slime AVC intra reconstruction with independent FFmpeg planes."""
import os
from pathlib import Path
import random
import re
import subprocess
import sys
import tempfile


def ffmpeg(*args):
    return subprocess.check_output(["ffmpeg", "-loglevel", "error", *args])


def decode(cli, path, target, command="h264-idr"):
    return subprocess.run([cli, command, path.name, target.name], cwd=path.parent,
                          env={**os.environ, "SLIME_GRANT_FS_ROOT": str(path.parent)},
                          capture_output=True)


def run(cli, root):
    # Verify the CLI and native I/O with a separate control.
    png = root / "control.png"
    ffmpeg("-f", "lavfi", "-i", "color=blue:size=16x16", "-frames:v", "1", str(png))
    assert decode(cli, png, root / "control.rgba", "png-decode").returncode == 0
    print("PNG control passed")
    for name, source, qp, options in [
        ("solid", "color=red:size=16x16", 26, "no-deblock=1"),
        ("small", "testsrc2=size=32x32", 19, "no-deblock=1"),
        ("crop", "testsrc2=size=70x50", 29, "no-deblock=1"),
        ("deblock", "testsrc2=size=96x64", 32, "deblock=1,1"),
        ("gradient", "testsrc=size=160x96", 14, "deblock=0,0"),
        ("stripes", "testsrc2=size=160x96", 28, "slices=3:deblock=1,1"),
        ("across", "testsrc2=size=130x98", 23, "slice-max-mbs=7"),
        ("single_mb", "testsrc=size=64x64", 21, "slice-max-mbs=1:no-deblock=1"),
    ]:
        path = root / (name + ".h264")
        out = path.with_suffix(".yuv")
        ffmpeg("-f", "lavfi", "-i", source, "-pix_fmt", "yuv420p", "-c:v", "libx264",
               "-threads", "1", "-frames:v", "1", "-profile:v", "baseline", "-qp", str(qp),
               "-x264-params", "keyint=1:" + options, str(path))
        reference = ffmpeg("-c:v", "h264", "-i", str(path), "-pix_fmt", "yuv420p",
                           "-f", "rawvideo", "-")
        result = decode(cli, path, out)
        assert result.returncode == 0, (name, result)
        actual = out.read_bytes()
        assert len(actual) == len(reference), (name, len(actual), len(reference))
        if actual != reference:
            i = next(i for i, pair in enumerate(zip(actual, reference)) if pair[0] != pair[1])
            raise AssertionError((name, i, actual[i], reference[i]))
        print(name, "exact", len(actual), "bytes")

    # High entropy exercises PCM and CAVLC escape paths at both ends of
    # the quantizer range. The same raw bytes are input to every encode.
    raw = root / "noise.yuv"
    raw.write_bytes(random.Random(740).randbytes(82 * 54 * 3 // 2))
    for qp in (1, 7, 15, 22, 32, 40, 50, 51):
        path = root / f"noise-{qp}.h264"
        out = path.with_suffix(".yuv")
        ffmpeg("-f", "rawvideo", "-pixel_format", "yuv420p", "-s", "82x54", "-i", str(raw),
               "-c:v", "libx264", "-threads", "1", "-frames:v", "1", "-profile:v", "baseline",
               "-qp", str(qp), "-x264-params", "keyint=1", str(path))
        reference = ffmpeg("-c:v", "h264", "-i", str(path), "-pix_fmt", "yuv420p",
                           "-f", "rawvideo", "-")
        result = decode(cli, path, out)
        assert result.returncode == 0 and out.read_bytes() == reference, (qp, result)
    print("noise exact at 8 quantizers")

    data = (root / "small.h264").read_bytes()
    bad = root / "bad.h264"
    other = root / "cabac.h264"
    ffmpeg("-f", "lavfi", "-i", "testsrc2=size=64x64", "-c:v", "libx264", "-threads", "1",
           "-profile:v", "main", "-x264-params", "cabac=1", "-frames:v", "1", str(other))
    # This is a valid Main-profile IDR. It used to exercise an unsupported
    # entropy mode. Compare the same picture and reject its truncated form.
    cabac = other.read_bytes()
    planes = ffmpeg("-c:v", "h264", "-i", other, "-pix_fmt", "yuv420p", "-f", "rawvideo", "-")
    assert len(planes) == 64 * 64 * 3 // 2
    result = decode(cli, other, root / "main.yuv")
    assert result.returncode == 0 and (root / "main.yuv").read_bytes() == planes, result
    stripes = (root / "stripes.h264").read_bytes()
    slices = [m.start() for m in re.finditer(b"\x00\x00\x01\x65", stripes)]
    assert len(slices) == 3
    omitted = stripes[:slices[1]] + stripes[slices[2]:]
    repeated = stripes[:slices[2]] + stripes[slices[1]:]
    for stream in [omitted, repeated, stripes[:slices[2]], data[:15], data[:-9], data[9:], b"\x00\x00\x01\xe5\xff",
                   cabac[:-9], data + data]:
        bad.write_bytes(stream)
        result = decode(cli, bad, root / "bad.yuv")
        assert result.returncode == 1 and b"ERR " in result.stderr, result
    print("invalid streams rejected")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        run(Path(sys.argv[1]).resolve(), Path(tmp))
