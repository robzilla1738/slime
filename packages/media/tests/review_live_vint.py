"""Mixed live clusters with short and long unknown-size encodings."""
from pathlib import Path
import subprocess
import sys
import tempfile

from test_d09_codecs_gpu import run_cli


def challenge(root, cli):
    clip = root / "short.webm"
    ff = ["ffmpeg", "-loglevel", "error"]
    subprocess.run([*ff, "-f", "lavfi", "-i", "testsrc2=s=136x88:r=19,hflip",
                    "-frames:v", "13", "-c:v", "libvpx", "-threads", "1", "-g", "3",
                    "-cluster_time_limit", "100", "-live", "1", clip], check=True)
    reference = subprocess.check_output([*ff, "-i", clip, "-fps_mode", "passthrough",
                                         "-pix_fmt", "yuv420p", "-f", "rawvideo", "-"])
    assert len(reference) == 136 * 88 * 3 // 2 * 13
    source = clip.read_bytes()
    cluster = bytes.fromhex("1f43b675")
    out = bytearray(source[:source.index(cluster)])
    cursor = len(out)
    count = 0
    while cursor < len(source):
        assert source[cursor:cursor+4] == cluster
        cursor += 4
        width = 9 - source[cursor].bit_length()
        end = cursor + width
        length = int.from_bytes(source[cursor:end], "big") ^ (1 << (7 * width))
        out.extend(cluster)
        out.extend((b"\xff", b"\x01" + b"\xff" * 7, source[cursor:end])[count % 3])
        out.extend(source[end:end+length])
        cursor = end + length
        count += 1
        if cursor < len(source):
            out.extend(b"\xec\x88" + cluster + bytes.fromhex("1654ae6b"))
    assert count >= 4 and cursor == len(source)
    live = root / "ranges.webm"
    live.write_bytes(out)
    result = run_cli(cli, root, ["webm-vp8", live.name, "planes"])
    assert result.returncode == 0, result
    assert (root / "planes").read_bytes() == reference
    live.write_bytes(out + cluster + b"\x20\x01")
    result = run_cli(cli, root, ["webm-vp8", live.name, "planes"])
    assert result.returncode == 1 and (root / "planes").read_bytes() == reference, result


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as temp:
        challenge(Path(temp), sys.argv[1])
