"""Interleaved MJPEG and RGB bitmaps, with index-free nested OpenDML records."""
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
from test_h264 import ffmpeg
from test_mp4_video import replace


def le(n):
    return struct.pack("<I", n)


def word(data, at):
    return struct.unpack_from("<I", data, at)[0]


def chunk(tag, body):
    return tag + le(len(body)) + body + bytes(len(body) % 2)


def blocks(data):
    cursor = data.index(b"movi") + 4
    result = []
    while cursor < len(data):
        size = word(data, cursor + 4)
        if data[cursor:cursor + 4] == b"01dc":
            result.append(data[cursor + 8:cursor + 8 + size])
        cursor += 8 + size + size % 2
    assert cursor == len(data) and len(result) == 5
    return result


def records(data, frames):
    hdrl = data[12:data.index(b"movi") - 8]
    units = [chunk(b"LIST", b"rec " + chunk(b"JUNK", b"odd") + chunk(b"01dc", x)) for x in frames]
    return (chunk(b"RIFF", b"AVI " + hdrl + chunk(b"LIST", b"movi" + b"".join(units[:2]))) +
            chunk(b"RIFF", b"AVIX" + chunk(b"LIST", b"movi" + b"".join(units[2:]))))


def abbreviate(jpeg):
    result = bytearray(jpeg[:2])
    pos = 2
    while jpeg[pos:pos+2] != b"\xff\xda":
        n = int.from_bytes(jpeg[pos+2:pos+4], "big") + 2
        if jpeg[pos+1] != 0xc4:
            result += jpeg[pos:pos+n]
        pos += n
    assert len(result) < pos
    return bytes(result) + jpeg[pos:]


def exercise(cli, root):
    movie, target = root / "clip.avi", root / "pixels.raw"
    env = {**os.environ, "SLIME_GRANT_FS_ROOT": str(root)}

    def run(mode, src, *args):
        return subprocess.run([cli, mode, src.name, target.name, *map(str, args)], cwd=root,
                              capture_output=True, env=env)

    for codec, fmt in [("mjpeg", "yuvj444p"), ("rawvideo", "bgr24"), ("rawvideo", "bgra")]:
        opts = ["-huffman", "default"] if codec == "mjpeg" else []
        ffmpeg("-y", "-f", "lavfi", "-i", "testsrc=size=91x58:rate=5", "-f", "lavfi", "-i",
               "anullsrc=r=8000:cl=mono", "-map", "1:a", "-map", "0:v", "-t", "1", "-pix_fmt",
               fmt, "-c:a", "pcm_s16le", "-c:v", codec, "-threads", "1", *opts, movie)
        expected = ffmpeg("-i", movie, "-map", "0:v", "-pix_fmt", "rgba", "-f", "rawvideo", "-")
        assert len(expected) == 91 * 58 * 4 * 5
        data = movie.read_bytes()
        frames = blocks(data)
        # FFmpeg also writes the stream tag inside a JUNK index reservation.
        # Corrupting that unused payload must leave playback unchanged.
        hint = data.index(b"01dc")
        first = data.index(b"01dc", data.index(b"movi") + 4)
        variants = [data, records(data, frames)]
        if hint != first:
            junk = data.rindex(b"JUNK", 0, hint)
            assert hint + 8 <= junk + 8 + word(data, junk + 4)
            ignored = replace(data, hint + 4, le(0xffffffff))
            movie.write_bytes(ignored)
            assert ffmpeg("-i", movie, "-map", "0:v", "-pix_fmt", "rgba", "-f", "rawvideo", "-") == expected
            variants.append(ignored)
        if codec == "mjpeg":
            control = root / "single.jpg"
            control.write_bytes(frames[0])
            assert run("jpeg-decode", control).returncode == 0
            print("JPEG control decoded", flush=True)
            full = target.read_bytes()
            variants.append(records(data, list(map(abbreviate, frames))))
        else:
            # Replace the negative bitmap height and reverse the stored rows.
            info = data.rindex(b"strf") + 8
            assert word(data, info + 8) == 2**32 - 58
            step = len(frames[0]) // 58
            bottom = [b"".join(f[i*step:(i+1)*step] for i in reversed(range(58))) for f in frames]
            variants.append(records(replace(data, info + 8, le(58)), bottom))
        for variant in variants:
            movie.write_bytes(variant)
            r = run("avi-video", movie, 5, len(expected))
            assert r.returncode == 0, (codec, fmt, r)
            got = target.read_bytes()
            if codec == "mjpeg":
                assert got[:len(full)] == full
                mae = sum(abs(a-b) for a,b in zip(got, expected, strict=True)) / len(expected)
                assert mae < 2, mae
                print(codec, fmt, mae)
            else:
                assert got == expected
        prior = target.read_bytes()
        for inputs, frames_cap, byte_cap in [(data, 4, len(expected)), (data, 5, len(expected)-1),
                (data[:-1], 5, len(expected)), (replace(data, first + 4, le(0xffffffff)), 5, len(expected)),
                (replace(data, data.rindex(b"strf") + 12, le(87)), 5, len(expected)),
                (records(data, frames[:-1]), 5, len(expected)), (records(data, [b""] + frames), 5, len(expected))]:
            movie.write_bytes(inputs)
            r = run("avi-video", movie, frames_cap, byte_cap)
            assert r.returncode == 1 and b"ERR " in r.stderr, r
            assert target.read_bytes() == prior


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        exercise(Path(sys.argv[1]).resolve(), Path(tmp))
