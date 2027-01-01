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


def exercise(cli, root, font):
    path = root / "run.ttf"
    path.write_bytes(font.read_bytes())
    compare(cli, root, path, "Slime")
    print(font.name, "Latin control exact", flush=True)
    for text in ("سلام", "ببب", "باب", "العربية", "مرحبا بالعالم", "لا إله", "دور روز",
                 "کتاب فارسی", "ب\u200cب", "ب\u200dب", "بِسْمِ", "عَرَبِيّ"):
        compare(cli, root, path, text)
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
