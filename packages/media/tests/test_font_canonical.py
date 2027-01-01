"""Font-sensitive canonical decomposition and recomposition against HarfBuzz."""
from pathlib import Path
import sys
import tempfile

from test_arabic_layout import compare
from test_font_shaping import run_cli


def exercise(cli, folder, arial, georgia):
    font = folder / "local.ttf"
    font.write_bytes(arial.read_bytes())
    for text in ("أُ", "اأُ", "آَ", "إِذ", "ؤٌ", "ئّ", "أُ", "أُ"):
        compare(cli, folder, font, text)
    for face in [arial, georgia]:
        font.write_bytes(face.read_bytes())
        compare(cli, folder, font, "A\u030a")
        print(face.name, "composition control exact", flush=True)
        for text in ("Å\u0323", "ö\u0323", "é\u0323", "ǎ\u0323", "q\u0344", "x\u0341",
                     "Å", "K", "Ω", "PÅQ", "q\u0344j", "s\u0323\u0307"):
            compare(cli, folder, font, text)
    for text in ("ǰ", "ά", "ẛ", "ǰǰ", "x\u0323", "x\u0327", "x\u0328",
                 "x\u0301\u0301", "x\u0323\u0323", "x\u0301\u0323"):
        compare(cli, folder, font, text)
    # The original count is still charged even when an accent is
    # absorbed. Missing letters expanding to two glyphs also need room.
    for text, size in [("Å", 32), ("A\u030a", 64), ("ǰ", 64), ("q\u0344", 96)]:
        for cap, result in [(size - 1, 1), (size, 0)]:
            got = run_cli(cli, folder, ["font-layout", font.name, text, str(cap)])
            assert got.returncode == result, (text, cap, got)
            if result:
                assert b"LimitExceeded" in got.stderr


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        exercise(Path(sys.argv[1]).resolve(), Path(tmp), Path(sys.argv[2]), Path(sys.argv[3]))
