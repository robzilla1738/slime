"""Apply a noncentral crop with signed fractional offsets, then rotate."""
from pathlib import Path
from struct import pack, unpack_from
import subprocess
import sys
import tempfile

from test_d09_codecs_gpu import run_cli


def transform(original, vertical):
    data = bytearray(original)
    crop = pack(">I4sIIIIiIiI", 40, b"clap", 39, 1, 51, 1, -7, 2, vertical, 2)
    props = crop + pack(">I4sB", 9, b"irot", 3)
    ipma = data.index(b"ipma") - 4
    end = data.index(b"mdat") - 4
    assert data[ipma + 18:end] == bytes([4, 1, 2, 131, 4])

    def bump(i, n):
        data[i:i+4] = pack(">I", unpack_from(">I", data, i)[0] + n)

    for name in (b"meta", b"iprp"):
        bump(data.index(name) - 4, len(props) + 2)
    bump(data.index(b"ipco") - 4, len(props))
    bump(ipma, 2)
    bump(data.index(b"iloc") + 18, len(props) + 2)
    data[ipma+18] += 2
    data[end:end] = bytes([133, 134])
    data[ipma:ipma] = props
    return data


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    subprocess.run(["ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc2=size=64x72",
                    "-frames:v", "1", "-c:v", "libsvtav1", "-preset", "12", "src.avif"],
                   cwd=root, check=True, stderr=subprocess.PIPE)
    source = (root / "src.avif").read_bytes()
    for name, data in [("base", source), ("rotated", transform(source, 9)),
                       ("invalid", transform(source, 23))]:
        (root / "frame").write_bytes(data)
        res = run_cli(sys.argv[1], root, ["avif-decode", "frame", name])
        if name == "invalid":
            assert res.returncode == 1 and not (root / name).exists(), res
        else:
            assert res.returncode == 0, res
    base = (root / "base").read_bytes()
    # Crop origin (9,15). Columns become rows in reverse vertical order.
    expected = b"".join(base[i:i+4] for x in range(9, 48) for y in reversed(range(15, 66))
                        for i in [4*(64*y+x)])
    assert (root / "rotated").read_bytes() == expected
