"""HarfBuzz oracle for composition, left-to-right anchoring and Hebrew marks."""
from pathlib import Path
import sys
import tempfile

from test_arabic_layout import compare
from test_font_shaping import run_cli


def verify(cli, root, font):
    path = root / "face.ttf"
    path.write_bytes(font.read_bytes())
    compare(cli, root, path, "Slime")
    print(font.name, "Latin control exact", flush=True)
    for text in ("a\u0301", "A\u030a", "Cafe\u0301!", "o\u0302\u0301", "x\u0301",
                 "q\u0323", "ω\u0301", "ε\u0301να", "е\u0308ж", "И\u0306од", "книга",
                 "קשת", "לֵב", "אֶבֶן", "עִיר", "שָׁלוֹם", "בַּ", "שָּׁ", "שׁוּק", "שָׁלוֹם עוֹלָם"):
        compare(cli, root, path, text)
    # Charge original scalar count, including marks absorbed into a glyph.
    for cap, code in [(63, 1), (64, 0)]:
        result = run_cli(cli, root, ["font-layout", path.name, "a\u0301", str(cap)])
        assert result.returncode == code, result
        if code:
            assert b"LimitExceeded" in result.stderr


if __name__ == "__main__":
    if len(sys.argv) < 3:
        raise SystemExit("pass the media CLI and at least one Hebrew and Latin TrueType font")
    with tempfile.TemporaryDirectory() as tmp:
        for item in sys.argv[2:]:
            verify(Path(sys.argv[1]).resolve(), Path(tmp), Path(item))
