"""Compare Arabic joining and mark positions with HarfBuzz using local fonts."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile

from test_font_shaping import run_cli


def compare(cli, root, path, text):
    args = ["hb-shape", "--shapers=ot", "--no-glyph-names", "--utf8-clusters",
            "--output-format=json", path, text]
    expected = [(g["g"], g["ax"], g["cl"], g["dx"], g["dy"])
                for g in json.loads(subprocess.check_output(args))]
    assert all(gid > 0 for gid, *_ in expected), (path, text)
    result = run_cli(cli, root, ["font-layout", path.name, text])
    assert result.returncode == 0, (text, result)
    got = [tuple(map(int, item.split(":"))) for item in result.stdout.decode().split()[2:]]
    assert got == expected, (path, text, got, expected)


def invalid_anchors(cli, root, path):
    data = bytearray(path.read_bytes())

    def word(i):
        return int.from_bytes(data[i:i + 2], "big")

    # Invalidate the coverage offset in each direct mark-to-base and mark-to-ligature subtable.
    # A matching mark must make this a decoding error, not a missing mark.
    directory = data.index(b"GPOS") + 8
    table = int.from_bytes(data[directory:directory + 4], "big")
    lookups = table + word(table + 8)
    for i in range(word(lookups)):
        lookup = lookups + word(lookups + 2 + 2 * i)
        if word(lookup) in (4, 5):
            for j in range(word(lookup + 4)):
                sub = lookup + word(lookup + 6 + 2 * j)
                data[sub + 2:sub + 4] = bytes(2)
    bad = root / "damaged.ttf"
    bad.write_bytes(data)
    result = run_cli(cli, root, ["font-layout", bad.name, "بِ لَا"])
    assert result.returncode == 1 and b"InvalidData" in result.stderr, result


def exercise(cli, root, font):
    path = root / "run.ttf"
    path.write_bytes(font.read_bytes())
    compare(cli, root, path, "Slime")
    print(font.name, "Latin control exact", flush=True)
    for text in ("سلام", "ببب", "باب", "العربية", "مرحبا بالعالم", "لا إله", "دور روز",
                 "کتاب فارسی", "ب\u200cب", "ب\u200dب", "بِسْمِ", "عَرَبِيّ", "لَا", "بَٰ", "أَحَد", "بَّ", "اللَّهِ"):
        compare(cli, root, path, text)
    invalid_anchors(cli, root, path)
    for cap, code in [(127, 1), (128, 0)]:
        result = run_cli(cli, root, ["font-layout", path.name, "سلام", str(cap)])
        assert result.returncode == code, result
        if code:
            assert b"LimitExceeded" in result.stderr


if __name__ == "__main__":
    if len(sys.argv) < 3:
        raise SystemExit("pass the CLI and at least one Arabic TrueType font")
    with tempfile.TemporaryDirectory() as tmp:
        for font in sys.argv[2:]:
            exercise(Path(sys.argv[1]).resolve(), Path(tmp), Path(font))
