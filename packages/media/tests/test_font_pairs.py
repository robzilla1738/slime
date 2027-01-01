"""Default OpenType pair positioning applies both value records once."""
from pathlib import Path
import json
import subprocess as sp
import sys
import tempfile

from test_font_shaping import make_test_ttf, run_cli, words


def gpos():
    scripts = words(1) + b"latn" + words(8, 4, 0, 0, 65535, 2, 0, 1)
    features = words(2) + b"kern" + words(14) + b"ss01" + words(20) + words(0, 1, 0, 0, 1, 1)
    # The active pair adjusts both advances and offsets. The second lookup
    # deliberately repeats it under an inactive stylistic feature.
    pair = words(2, 0, 1, 8, 1, 12, 5, 6, 1, 18, 1, 1, 1, 1, 2, 7, 65506, 21, 40)
    lookups = words(2, 6, 6+len(pair)) + pair + pair
    return (words(1, 0, 10, 10+len(scripts), 10+len(scripts)+len(features))
            + scripts + features + lookups)


def test(cli, root):
    path = root / "pairs.ttf"
    path.write_bytes(make_test_ttf(gpos=gpos()))
    trace = sp.check_output(["hb-shape", "--shapers=ot", "--no-glyph-names", "--utf8-clusters",
                             "--output-format=json", path, "ABAB"])
    oracle = [(g["g"], g["ax"], g["cl"], g["dx"], g["dy"]) for g in json.loads(trace)]
    assert oracle == [(1, 570, 0, 7, 0), (2, 740, 1, 0, 21), (1, 570, 2, 7, 0), (2, 740, 3, 0, 21)]
    result = run_cli(cli, root, ["font-shape", path.name, "ABAB"])
    assert result.stdout.strip() == b"OK count=4 1:570 2:740 1:570 2:740", result
    result = run_cli(cli, root, ["font-layout", path.name, "ABAB"])
    values = [tuple(map(int, item.split(":"))) for item in result.stdout.decode().split()[2:]]
    assert values == oracle


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        test(Path(sys.argv[1]).resolve(), Path(tmp))
