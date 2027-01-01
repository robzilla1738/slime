"""Verify composed and decomposed Latin text after multi-byte prefixes."""
import json
import os
from pathlib import Path
import subprocess
import sys
import unicodedata

cli = Path(sys.argv[1]).resolve()
for arg in sys.argv[2:]:
    font = Path(arg).resolve()
    phrase = "ë ÀÅ áí Žć ǘ"
    for form in ("NFC", "NFD"):
        text = unicodedata.normalize(form, phrase)
        refs = json.loads(subprocess.check_output(
            ["hb-shape", "-O", "json", "--no-glyph-names", "--utf8-clusters", font, text]))
        want = [(g["g"], g["ax"], g["cl"], g["dx"], g["dy"]) for g in refs]
        output = subprocess.check_output([cli, "font-layout", font.name, text],
            cwd=font.parent, env={**os.environ, "SLIME_GRANT_FS_ROOT": str(font.parent)},
            text=True, timeout=10)
        actual = [tuple(map(int, g.split(":"))) for g in output.split()[2:]]
        assert actual == want, (font.name, form, actual, want)
        print(font.name, form, len(actual))
