"""VP9 high-depth playback against the FFmpeg and libvpx reference decoders."""
from pathlib import Path
import struct
import sys
import tempfile

from test_h264 import decode, ffmpeg
from test_vp9_video import encode


def reference(path, depth):
    outputs = [ffmpeg("-c:v", codec, "-i", path, "-fps_mode", "passthrough",
                      "-pix_fmt", f"yuv420p{depth}le", "-f", "rawvideo", "-")
               for codec in ("vp9", "libvpx-vp9")]
    assert outputs[0] == outputs[1]
    return outputs[0]


def exercise(cli, root):
    source = "testsrc2=size=174x106:rate=12"
    control = root / "control.ivf"
    out = root / "samples.raw"
    encode(control, source, 3, [])
    assert decode(cli, control, out, "vp9-ivf").returncode == 0
    print("8-bit control passed")
    for depth in (10, 12):
        for lossless in (1, 0):
            count = 5 if lossless else 11
            name = f"vp9-{depth}-{lossless}"
            file = root / (name + ".ivf")
            data, packets = encode(file, source + f",format=yuv420p{depth}le", count,
                                   ["-profile:v", "2", "-pix_fmt", f"yuv420p{depth}le",
                                    "-crf", "0" if lossless else "32", "-lossless", str(lossless), "-lag-in-frames", "0"])
            expected = reference(file, depth)
            assert len(expected) == count * 174 * 106 * 3
            assert any(v & ((1 << (depth-8)) - 1) for v in expected[::2])
            key = root / (name + ".key")
            key.write_bytes(packets[0])
            webm = root / (name + ".webm")
            ffmpeg("-i", file, "-c", "copy", webm)
            for mode, path, truth in [
                ("vp9-key", key, expected[:174 * 106 * 3]),
                ("vp9-ivf", file, expected),
                ("webm-vp9", webm, expected),
            ]:
                result = decode(cli, path, out, f"{mode}-{depth}")
                assert result.returncode == 0, (name, mode, result)
                actual = out.read_bytes()
                assert actual == truth, (name, mode, len(actual), len(truth),
                                         next((i, a, b) for i, (a, b) in enumerate(zip(actual, truth))
                                              if a != b))
            # Profile 2 show_existing_frame, slot zero.
            again = root / (name + "-repeat.ivf")
            again.write_bytes(data[:24] + struct.pack("<I", count+1) + data[28:]
                              + struct.pack("<IQB", 1, count, 0x98))
            assert decode(cli, again, out, f"vp9-ivf-{depth}").returncode == 0
            final = reference(again, depth)
            assert out.read_bytes() == final and final == expected + expected[-174*106*3:]
            short = root / "short.ivf"
            short.write_bytes(data[:-3])
            for bad, mode in [(short, f"vp9-ivf-{depth}"), (file, "vp9-ivf"),
                              (control, f"vp9-ivf-{depth}"), (file, f"vp9-ivf-{22-depth}")]:
                assert decode(cli, bad, out, mode).returncode == 1
                assert out.read_bytes() == final
            print(name, "key, IVF, WebM and repeat exact")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        exercise(str(Path(sys.argv[1]).resolve()), Path(folder))
