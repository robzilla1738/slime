"""Compare raw and edited clocks without changing the original picture bytes."""
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile

from test_h264 import decode
from test_mp4_timeline import encode


def timeline(raw, entries, wide):
    at = raw.index(b"elst") - 4
    size = int.from_bytes(raw[at:at+4], "big")
    body = struct.pack(">II", int(wide) << 24, len(entries))
    for duration, media, rate in entries:
        body += struct.pack(">QqI" if wide else ">IiI", duration, media, rate)
    change = len(body) + 8 - size
    buf = bytearray(raw)
    assert raw.index(b"mdat") < raw.index(b"moov")
    for tag in [b"moov", b"trak", b"edts", b"elst"]:
        pos = raw.index(tag) - 4
        old, = struct.unpack_from(">I", raw, pos)
        struct.pack_into(">I", buf, pos, old + change)
    buf[at+8:at+size] = body
    return buf


def run(cli, root):
    src = root / "movie.mp4"
    encode(src, "h264", "")
    control = root / "control.raw"
    assert decode(cli, src, control, "timed-h264").returncode == 0
    print("unmodified media clock passed", flush=True)
    raw = src.read_bytes()
    target = root / "frames.raw"

    def seek(ticks):
        return subprocess.run([cli, "movie-h264", src.name, target.name, *map(str,ticks)], cwd=root,
                              env={**os.environ, "SLIME_GRANT_FS_ROOT": str(root)}, capture_output=True)

    # FFprobe applies the original edit when listing presentation times.
    times = subprocess.check_output(["ffprobe", "-v", "error", "-select_streams", "v",
                                     "-show_entries", "frame=pts", "-of", "csv=p=0", src])
    assert list(map(int, times.split())) == list(range(0,1600,100))
    query = [0,83,84,499,500,1250,1333,1334,2**64-1]
    result = seek(query)
    assert result.returncode == 0, result
    assert result.stdout.split() == b"1000 1 0 0 1 5 6 15 15 - -".split(), result
    assert target.read_bytes() == control.read_bytes()
    for wide in (False, True):
        gap = 2**33 if wide else 250
        rows = [(gap,-1,65536), (500,500,65536), (275,300,0), (250,200,65536)]
        src.write_bytes(timeline(raw, rows, wide))
        ticks = [0, gap-1, gap, gap+83, gap+84, gap+499, gap+500,
                 gap+774, gap+775, gap+1024, gap+1025]
        result = seek(ticks)
        assert result.returncode == 0, result
        assert result.stdout.split() == b"1000 4 - - 3 3 4 8 1 1 0 2 -".split(), result
        assert target.read_bytes() == control.read_bytes()
    for entries in [[(100,-2,65536)], [(100,0,32768)], [(2**64-1,-1,65536),(1,0,65536)]]:
        target.write_bytes(b"untouched")
        src.write_bytes(timeline(raw, entries, True))
        result = seek([0])
        assert result.returncode == 1 and b"ERR " in result.stderr, result
        assert target.read_bytes() == b"untouched"


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        run(Path(sys.argv[1]).resolve(), Path(tmp))
