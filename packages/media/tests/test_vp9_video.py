"""Delta frames must decode byte for byte, with no partial output on failure."""
from pathlib import Path
import struct
import subprocess
import sys
import tempfile

from test_vp9 import reference, run


def encode(path, source, frames, extra):
    subprocess.run(["ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i", source,
                    "-frames:v", str(frames), "-c:v", "libvpx-vp9", "-threads", "1",
                    "-g", "20", "-crf", "32", "-b:v", "0", "-pix_fmt", "yuv420p",
                    *extra, "-f", "ivf", "-y", path], check=True)
    stream = path.read_bytes()
    packets = []
    pos = 32
    while pos < len(stream):
        end = pos + 12 + struct.unpack_from("<I", stream, pos)[0]
        packets.append(stream[pos+12:end])
        pos = end
    assert pos == len(stream) and len(packets) == frames
    assert (packets[0][0] & 4) == 0 and (packets[1][0] & 4) == 4
    return stream, packets


def check(cli, folder, source, frames, extra):
    path = folder / "video.ivf"
    data, packets = encode(path, source, frames, extra)
    want = reference(path, "vp9")
    assert want == reference(path, "libvpx-vp9")
    result = run(cli, folder, packets[0])
    assert result.returncode == 0 and want.startswith((folder / "out.raw").read_bytes())
    result = run(cli, folder, data, "vp9-ivf")
    assert result.returncode == 0, (source, extra, result)
    got = (folder / "out.raw").read_bytes()
    assert want == got, (source, extra, len(got), len(want),
                         next(((i, a, b) for i, (a, b) in enumerate(zip(got, want)) if a != b), None))
    assert run(cli, folder, packets[1]).returncode == 1
    # Rebuild a structurally valid IVF missing the initial reference frame.
    no_key = data[:24] + struct.pack("<I", frames-1) + data[28:32] + data[44+len(packets[0]):]
    assert run(cli, folder, no_key, "vp9-ivf").returncode == 1
    assert run(cli, folder, data[:-3], "vp9-ivf").returncode == 1
    assert (folder / "out.raw").read_bytes() == got
    # Append show_existing_frame for slot 0, which aliases the last shown
    # picture in these low-delay clips. Independently decode the modified IVF.
    repeat = data[:24] + struct.pack("<I", frames+1) + data[28:] + struct.pack("<IQB", 1, frames, 0x88)
    path.write_bytes(repeat)
    again = reference(path, "vp9")
    assert again == reference(path, "libvpx-vp9")
    assert run(cli, folder, repeat, "vp9-ivf").returncode == 0
    assert (folder / "out.raw").read_bytes() == again


def test(cli, folder):
    check(cli, folder, "color=red:size=64x64:rate=12", 4, [])
    check(cli, folder, "testsrc2=size=128x96:rate=12", 6, [])
    live = ["-deadline", "realtime", "-cpu-used", "6", "-lag-in-frames", "0"]
    check(cli, folder, "testsrc2=size=134x94:rate=12", 5, live)
    check(cli, folder, "testsrc2=size=144x88:rate=12", 24, ["-lag-in-frames", "0", "-auto-alt-ref", "0"])
    check(cli, folder, "testsrc2=size=526x318:rate=24", 4, ["-tile-columns", "1", "-tile-rows", "1", "-lag-in-frames", "0"])
    check(cli, folder, "testsrc2=size=128x72:rate=12", 5, ["-crf", "0", "-lossless", "1", "-lag-in-frames", "0"])
    check(cli, folder, "testsrc2=size=128x96:rate=12", 6,
          ["-error-resilient", "1", "-lag-in-frames", "0", "-auto-alt-ref", "0"])


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        test(Path(sys.argv[1]).resolve(), Path(tmp))
