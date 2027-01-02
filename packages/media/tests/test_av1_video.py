"""Decode every independently coded AV1 frame, including across tile boundaries."""
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from PIL import Image
from test_av1_lossless import run


def encode(path, size, frames, cols=0, rows=0, intra=True):
    source = f"testsrc2=size={size}:rate=3"
    options = f"tile-columns={cols}:tile-rows={rows}"
    subprocess.run(["ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i", source,
                    "-frames:v", str(frames), "-c:v", "libsvtav1", "-preset", "10",
                    "-crf", "32", "-g", "1" if intra else "24", "-svtav1-params", options,
                    "-pix_fmt", "yuv420p", "-f", "obu", path], check=True, capture_output=True)


def compare(cli, path, mode):
    expected = subprocess.check_output(["ffmpeg", "-loglevel", "error", "-c:v", "libdav1d",
                                        "-i", path, "-fps_mode", "passthrough", "-c:v", "rawvideo",
                                        "-f", "rawvideo", "-"])
    result = run(cli, path, mode)
    assert result.returncode == 0, (path.name, result)
    got = (path.parent / "out.raw").read_bytes()
    assert got == expected, (path.name, len(got), len(expected),
                             next(((i, a, b) for i, (a, b) in enumerate(zip(got, expected)) if a != b), None))


def obu(kind, payload):
    size = len(payload)
    prefix = bytearray([(kind << 3) | 2])
    while size >= 128:
        prefix.append((size & 127) | 128)
        size >>= 7
    prefix.append(size)
    return bytes(prefix) + payload


def split_groups(path):
    # Independently turn an SVT-AV1 frame OBU into a frame header followed by
    # four tile groups. Let FFmpeg find the variable-length header boundaries.
    trace = subprocess.run(["ffmpeg", "-hide_banner", "-i", path, "-c:v", "copy",
                            "-bsf:v", "trace_headers", "-f", "null", "-"], check=True,
                           text=True, capture_output=True).stderr
    start = int(re.search(r"(\d+)\s+show_existing_frame ", trace)[1])
    end = int(re.search(r"(\d+)\s+reduced_tx_set ", trace)[1]) + 1
    count = int(re.search(r"tile_size_bytes_minus1 .* = (\d+)", trace)[1]) + 1
    stream = path.read_bytes()
    assert stream.startswith(b"\x12\x00\x0a") and stream[3] < 128
    offset = 4 + stream[3]
    assert stream[offset] == 0x32
    frame = stream[offset:]
    header = bytearray(frame[start//8:end//8+1])
    if end % 8 == 0:
        header[-1] = 0
    header[-1] |= 128 >> (end % 8)
    prefix = stream[:offset] + obu(3, header)
    pos = (end+7)//8
    assert frame[pos] == 0
    pos += 1
    groups = []
    for i in range(4):
        if i < 3:
            n = int.from_bytes(frame[pos:pos+count], "little") + 1
            pos += count
        else:
            n = len(frame) - pos
        assert n > 0
        groups.append(obu(4, bytes([128 + i*40]) + frame[pos:pos+n]))
        pos += n
    # 320x256 is a 5x4 grid of 64-pixel superblocks. Spell the same
    # (3,2) x (2,2) partition as explicit widths/heights. The four ns()
    # symbols for 2/5, 1/2, 1/4 and 1/2 are 10, 1, 01 and 1 respectively.
    assert re.search(r"use_128x128_superblock .* = 0", trace)
    uniform = int(re.search(r"(\d+)\s+uniform_tile_spacing_flag ", trace)[1])
    context = int(re.search(r"(\d+)\s+context_update_tile_id ", trace)[1])
    bits = "".join(f"{n:08b}" for n in frame[:end//8+1])
    explicit = bits[start:uniform] + "0101011" + bits[context:end] + "1"
    explicit += "0" * (-len(explicit) % 8)
    alternate = stream[:offset] + obu(3, int(explicit, 2).to_bytes(len(explicit)//8, "big"))
    corrupt = bytearray(stream)
    pos = offset + (end+7)//8 + 1
    corrupt[pos:pos+count] = b"\xff" * count
    return prefix, groups, alternate, corrupt


def test(cli, folder):
    control = folder / "control.avif"
    Image.new("RGB", (32, 32), (142, 20, 95)).save(control, quality=80)
    single = folder / "control.obu"
    subprocess.run(["ffmpeg", "-loglevel", "error", "-i", control, "-c", "copy",
                    "-f", "obu", single], check=True)
    compare(cli, single, "av1-still")
    for size, cols, rows in [("128x96", 0, 0), ("320x256", 1, 1), ("512x144", 2, 0),
                             ("256x386", 0, 1), ("334x274", 1, 1)]:
        key = folder / f"key-{size}.obu"
        encode(key, size, 1, cols, rows)
        compare(cli, key, "av1-still")
        clip = folder / f"clip-{size}.obu"
        encode(clip, size, 3, cols, rows)
        compare(cli, clip, "av1-video")
        assert run(cli, clip, "av1-still").returncode == 1
    prefix, groups, alternate, corrupt = split_groups(folder / "key-320x256.obu")
    split = folder / "split.obu"
    split.write_bytes(prefix + b"".join(groups))
    compare(cli, split, "av1-still")
    reference = (folder / "out.raw").read_bytes()
    split.write_bytes(alternate + b"".join(groups))
    compare(cli, split, "av1-still")
    assert (folder / "out.raw").read_bytes() == reference
    split.write_bytes(corrupt)
    assert run(cli, split, "av1-still").returncode == 1
    for invalid in [groups[:3], groups[1:], groups[::-1], groups + [groups[3]],
                    [groups[0], groups[0]] + groups[2:], groups[:3] + [groups[3][:-1]]]:
        split.write_bytes(prefix + b"".join(invalid))
        assert run(cli, split, "av1-video").returncode == 1
    inter = folder / "inter.obu"
    encode(inter, "128x96", 3, intra=False)
    # This is a valid hierarchical stream. Keep the original encode
    # and require all three pictures, then damage the reference chain.
    compare(cli, inter, "av1-video")
    before = (folder / "out.raw").read_bytes()
    assert len(before) == 128 * 96 * 3 // 2 * 3
    data = inter.read_bytes()
    assert data.startswith(bytes([18, 0, 10])) and data[3] < 128
    key = 4 + data[3]
    assert data[key] == 0x32
    end = key + 1
    length = 0
    for shift in range(0, 56, 7):
        byte = data[end]
        end += 1
        length |= (byte & 127) << shift
        if byte < 128:
            break
    end += length
    assert data[end:end + 2] == bytes([18, 0])
    for damaged in (data[:-1], data[:key] + data[end:]):
        inter.write_bytes(damaged)
        assert run(cli, inter, "av1-video").returncode == 1
        assert (folder / "out.raw").read_bytes() == before


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        test(Path(sys.argv[1]).resolve(), Path(tmp))
