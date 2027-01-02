"""Demux fragmented media and compare every decoded frame with independent codecs."""
from pathlib import Path
import subprocess
import sys
import tempfile

from test_h264 import ffmpeg, decode
from test_mp4_video import compare, word, be, replace
from test_av1_video import encode


def reference(path, codec):
    return ffmpeg("-c:v", codec, "-i", path, "-map", "0:v", "-fps_mode", "passthrough",
                  "-pix_fmt", "yuv420p", "-f", "rawvideo", "-")


def fragmented(source, target, flags):
    ffmpeg("-i", source, "-map", "0", "-c", "copy", "-movflags", flags, target)
    data = target.read_bytes()
    assert b"mvex" in data and data.count(b"moof") >= 2 and data.count(b"mdat") >= 2
    return data


def box(tag, body):
    return be(8 + len(body)) + tag + body


def backwards_base(source, fragmented):
    # Point each tfhd at the end of its mdat. Reach the first sample with a
    # negative offset and the second by continuing after the first run.
    raw = source.read_bytes()
    packets = subprocess.check_output(["ffprobe", "-v", "error", "-show_entries",
                                       "packet=size,pos", "-of", "csv=p=0", source], text=True)
    samples = [raw[pos:pos + size] for size, pos in
               (map(int, row.split(",")) for row in packets.splitlines())]
    assert len(samples) == 12
    prefix = fragmented[:fragmented.index(b"moof") - 4]
    prefix = replace(prefix, prefix.index(b"trex") + 20, be(len(samples[0])))
    for i in range(0, len(samples), 2):
        payload = samples[i] + samples[i + 1]
        mfhd = box(b"mfhd", be(0) + be(1 + i // 2))
        size = be(len(samples[i])) if i else b""
        first = box(b"trun", be(1) + be(1) + be(2**32 - len(payload)))
        second = box(b"trun", be(0x200) + be(1) + be(len(samples[i + 1])))

        def fragment(base):
            header = box(b"tfhd", be(17 if i else 1) + be(1) + base.to_bytes(8, "big") + size)
            return box(b"moof", mfhd + box(b"traf", header + first + second))

        mdat = box(b"mdat", payload)
        prefix += fragment(len(prefix) + len(fragment(0)) + len(mdat)) + mdat
    return prefix


def exercise(cli, root):
    original = root / "original.mp4"
    ffmpeg("-f", "lavfi", "-i", "testsrc2=size=126x82:rate=8", "-f", "lavfi", "-i",
           "anullsrc=r=48000:cl=mono", "-t", "1.5", "-map", "1:a", "-map", "0:v", "-c:a",
           "aac", "-c:v", "libx264", "-profile:v", "baseline", "-threads", "1", "-qp", "23",
           "-x264-params", "slices=3:ref=1:keyint=4:scenecut=0", original)
    expected = reference(original, "h264")
    assert len(expected) == 12 * 126 * 82 * 3 // 2
    compare(cli, original, "mp4-h264", expected)
    print("unfragmented control exact", flush=True)
    for n, flags in enumerate(("+frag_keyframe+empty_moov+default_base_moof", "+frag_keyframe",
                               "+frag_keyframe+empty_moov+omit_tfhd_offset",
                               "+frag_keyframe+empty_moov+separate_moof")):
        movie = root / f"avc{n}.mp4"
        data = fragmented(original, movie, flags)
        assert data.index(b"soun") < data.index(b"vide")
        assert (data.index(b"mdat") < data.index(b"moof")) == (n == 1)
        assert reference(movie, "h264") == expected
        compare(cli, movie, "mp4-h264", expected)
    single = root / "single.mp4"
    ffmpeg("-i", original, "-map", "0:v", "-c", "copy", single)
    movie = root / "frag.mp4"
    data = fragmented(single, movie, "+frag_keyframe+empty_moov+default_base_moof")
    compare(cli, movie, "mp4-h264", expected)
    negative = root / "negative.mp4"
    negative.write_bytes(backwards_base(single, data))
    compare(cli, negative, "mp4-h264", expected)
    run = data.index(b"trun")
    header = data.index(b"tfhd")
    seq = data.index(b"mfhd")
    offset = word(data, run + 12)
    assert word(data, run + 4) & 0x201 == 0x201
    second = data.index(b"mfhd", seq + 4)
    bad = root / "bad.mp4"
    prior = bad.with_suffix(".yuv")
    prior.write_bytes(b"prior")
    for broken in (replace(data, run + 12, be(0xffffffff)), replace(data, run + 12, be(offset - 1)),
                   replace(data, run + 8, be(0xffffffff)), replace(data, run + 4, be(0x02000000)),
                   replace(data, header + 8, be(0)), replace(data, header + 4, be(0x30000)),
                   replace(data, second + 8, be(word(data, seq + 8))), replace(data, seq, b"free"),
                   replace(data, run, b"free"), replace(data, data.index(b"trex"), b"free"),
                   replace(data, data.index(b"mvex"), b"free"), replace(data, header, b"free"),
                   replace(data, data.index(b"mdat"), b"free"), data[:data.rindex(b"mdat") + 8]):
        bad.write_bytes(broken)
        r = decode(cli, bad, prior, "mp4-h264")
        assert r.returncode == 1 and b"ERR " in r.stderr, r
        assert prior.read_bytes() == b"prior"
    hevc = root / "intra.mp4"
    ffmpeg("-f", "lavfi", "-i", "testsrc2=size=96x80:rate=3", "-frames:v", "4", "-c:v",
           "libx265", "-x265-params", "log-level=error:pools=1:frame-threads=1:ctu=32:keyint=1",
           "-tag:v", "hvc1", hevc)
    av1 = root / "frames.obu"
    encode(av1, "128x96", 4)
    for src, mode, codec in [(hevc, "hevc", "hevc"), (av1, "av1", "libdav1d")]:
        dst = root / f"{mode}.mp4"
        fragmented(src, dst, "+frag_keyframe+empty_moov+default_base_moof")
        planes = reference(dst, codec)
        assert planes == reference(src, codec)
        compare(cli, dst, "mp4-" + mode, planes)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        exercise(Path(sys.argv[1]).resolve(), Path(tmp))
