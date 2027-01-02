"""Compare single-script runs against the locally installed shaping oracle."""
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

from test_d09_codecs_gpu import run_cli

with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    shutil.copyfile(sys.argv[2], root / "arabic.ttf")
    for phrase in ["تجربة", "شجرة", "قلوب", "بداية", "سَفَر", "الطريق"]:
        raw = subprocess.check_output(["hb-shape", "--no-glyph-names", "--utf8-clusters",
                                      "--output-format=json", "arabic.ttf", phrase], cwd=root)
        expected = [(o["g"], o["ax"], o["cl"], o["dx"], o["dy"]) for o in json.loads(raw)]
        output = run_cli(sys.argv[1], root, ["font-layout", "arabic.ttf", phrase])
        assert output.returncode == 0, output.stderr
        actual = [tuple(map(int, p.split(":"))) for p in output.stdout.decode().split()[2:]]
        assert actual == expected, (phrase, actual, expected)
        print(phrase, len(actual))
