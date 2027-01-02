"""Variable durations, ties and negative display times in a single AVC track."""
from pathlib import Path
from struct import pack, unpack_from
import os
import subprocess
import sys
import tempfile


def box(kind, body):
    return pack(">I4s", len(body) + 8, kind) + body


def retime(blob, durations, offsets):
    pieces = []
    at = 0
    while at < len(blob):
        count, kind = unpack_from(">I4s", blob, at)
        assert 8 <= count <= len(blob) - at
        body = blob[at + 8:at + count]
        if kind in (b"moov", b"trak", b"mdia", b"minf", b"stbl"):
            pieces.append(box(kind, retime(body, durations, offsets)))
        elif kind == b"stts":
            pieces.append(box(kind, pack(">II", 0, len(durations)) +
                              b"".join(pack(">II", 1, d) for d in durations)))
            pieces.append(box(b"ctts", pack(">II", 1 << 24, len(offsets)) +
                              b"".join(pack(">Ii", 1, d) for d in offsets)))
        else:
            pieces.append(blob[at:at + count])
        at += count
    return b"".join(pieces)


def challenge(cli, root):
    source = root / "frames.mp4"
    subprocess.run(["ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i",
                    "testsrc2=size=96x64:rate=10", "-frames:v", "6", "-c:v", "libx264",
                    "-g", "1", "-bf", "0", "-video_track_timescale", "1000",
                    "-use_editlist", "0", str(source)], check=True)
    raw = subprocess.check_output(["ffmpeg", "-loglevel", "error", "-i", str(source),
                                   "-pix_fmt", "yuv420p", "-f", "rawvideo", "-"])
    size = 96 * 64 * 3 // 2
    assert len(raw) == size * 6
    original = source.read_bytes()
    assert original.index(b"mdat") < original.index(b"moov") and b"ctts" not in original
    durations = [67, 101, 73, 129, 131, 99]
    display = [202, 202, 3, -20, 3, 102]
    decode = [sum(durations[:i]) for i in range(6)]
    order = [3, 2, 4, 5, 0, 1]
    expected = b"".join(raw[i * size:(i + 1) * size] for i in order)
    clip = root / "retimed.mp4"
    clip.write_bytes(retime(original, durations, [p - d for p, d in zip(display, decode)]))
    output = root / "retimed.yuv"
    report = subprocess.check_output(
        [cli, "timed-h264", clip.name, output.name], cwd=root, text=True,
        env=dict(os.environ, SLIME_GRANT_FS_ROOT=str(root)),
    )
    assert report.split() == ["1000"] + [
        f"{display[i]}:{i}:{decode[i]}:{durations[i]}" for i in order
    ], report
    assert output.read_bytes() == expected


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as work:
        challenge(Path(sys.argv[1]).resolve(), Path(work).resolve())
