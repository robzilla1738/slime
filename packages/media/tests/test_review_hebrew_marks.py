"""Compare reordered marks, accent composition and byte offsets with HarfBuzz."""
import json
import os
from pathlib import Path
import subprocess
import sys


def compare(binary: Path, font: Path, text: str):
    expected = json.loads(subprocess.check_output(
        ["hb-shape", "--no-glyph-names", "--utf8-clusters", "-O", "json", font, text],
        text=True, timeout=15,
    ))
    positions = [tuple(g[k] for k in ("g", "ax", "cl", "dx", "dy")) for g in expected]
    out = subprocess.check_output(
        [binary, "font-layout", font.name, text], text=True, cwd=font.parent,
        env=dict(os.environ, SLIME_GRANT_FS_ROOT=str(font.parent)), timeout=15,
    )
    actual = [tuple(map(int, g.split(":"))) for g in out.split()[2:]]
    assert actual == positions, (ascii(text), actual, positions)


if __name__ == "__main__":
    cli = Path(sys.argv[1]).resolve()
    ttf = Path(sys.argv[2]).resolve()
    for case in ("אבָגד", "ש\u05c1\u05b8לוֹם", "ש\u05b8\u05c1לוֹם",
                 "a\u030aZ", "ε\u0301να", "И\u0306од", "ι\u0308ς", "яи\u0306",
                 "כֹּחַ", "n\u0303x\u0323", "ד\u05b8\u05bdף", "ד\u05bd\u05b8ף",
                 "ד\u05b8\u05b0ף", "ד\u05b0\u05b8ף"):
        compare(cli, ttf, case)
