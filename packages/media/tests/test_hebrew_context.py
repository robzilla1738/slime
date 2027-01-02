"""Require contextual spacing of paired Hebrew marks, in either input order."""
from pathlib import Path
import sys
import tempfile

from test_arabic_layout import compare
from test_font_shaping import run_cli


def damage_chains(path):
    data = bytearray(path.read_bytes())

    def word(i):
        return int.from_bytes(data[i:i + 2], "big")

    def offset(i):
        return int.from_bytes(data[i:i + 4], "big")

    gpos = offset(data.index(b"GPOS") + 8)
    lookups = gpos + word(gpos + 8)
    changed = 0
    for i in range(word(lookups)):
        lookup = lookups + word(lookups + 2 + 2 * i)
        if word(lookup) != 8:
            continue
        for j in range(word(lookup + 4)):
            sub = lookup + word(lookup + 6 + 2 * j)
            if word(sub) != 3:
                continue
            pos = sub + 2
            for _ in range(3):
                pos += 2 + 2 * word(pos)
            for k in range(word(pos)):
                record = pos + 4 + k * 4
                data[record:record + 2] = b"\xff\xff"
                changed += 1
    assert changed
    path.write_bytes(data)


def verify(cli, root, font):
    path = root / "face.ttf"
    path.write_bytes(font.read_bytes())
    compare(cli, root, path, "כָל")
    print("single control exact", flush=True)
    for base in "דכמנת":
        for pair in ("\u05b8\u05bd", "\u05b0\u05b8", "\u05b4\u05b7", "\u05b6\u05bd"):
            compare(cli, root, path, base + pair + "ף")
            compare(cli, root, path, base + pair[::-1] + "ף")
    damage_chains(path)
    result = run_cli(cli, root, ["font-layout", path.name, "דָֽף"])
    assert result.returncode and b"InvalidData" in result.stderr, result


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(sys.argv[1]).resolve(), Path(tmp), Path(sys.argv[2]))
