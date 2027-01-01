"""Default Latin shaping must honor feature routing and keep byte clusters."""
from pathlib import Path
import json
import struct
import subprocess as sp
import sys
import tempfile

from test_d09_codecs_gpu import make_test_ttf, run_cli


def words(*values):
    return struct.pack(">" + "H" * len(values), *values)


def gsub(script=b"latn", last=2, replacement=3, extension=False):
    # Required ccmp maps C to A. Standard liga maps AB to C. An optional
    # stylistic-set lookup would instead map A to B and ruin both results.
    lang = words(0, 0, 2, 1, 2)
    scripts = words(1) + script + words(8, 4, 0) + lang
    features = (words(3) + b"ccmp" + words(20) + b"liga" + words(26) + b"ss01" + words(32)
                + words(0, 1, 0, 0, 1, last, 0, 1, 1))
    single = words(1, 0, 1, 8, 2, 8, 1, 1, 1, 1, 3)
    stylistic = words(1, 0, 1, 8, 1, 6, 1, 1, 1, 1)
    ligature = words(4, 0, 1, 8, 1, 8, 1, 14, 1, 1, 1, 1, 4, replacement, 2, 2)
    if extension:
        ligature = words(7, 0, 1, 8, 1, 4, 0, 8) + ligature[8:]
    lookups = (words(3, 8, 8+len(single), 8+len(single)+len(stylistic))
               + single + stylistic + ligature)
    return (words(1, 0, 10, 10+len(scripts), 10+len(scripts)+len(features))
            + scripts + features + lookups)


def compare(cli, root, font, text, *expected):
    path = root / "client.ttf"
    path.write_bytes(font)
    trace = sp.check_output(["hb-shape", "--shapers=ot", "--no-glyph-names", "--utf8-clusters",
                             "--output-format=json", path, text])
    oracle = [(g["g"], g["ax"], g["cl"]) for g in json.loads(trace)]
    if expected:
        assert list(expected) == oracle, (expected, oracle)
    result = run_cli(cli, root, ["font-shape", path.name, text])
    assert result.returncode == 0, result
    got = [tuple(map(int, item.split(":"))) for item in result.stdout.decode().split()[2:]]
    assert got == [(g, a) for g, a, c in oracle], (text, got, oracle)
    result = run_cli(cli, root, ["font-layout", path.name, text])
    assert result.returncode == 0, result
    layout = [tuple(map(int, item.split(":"))) for item in result.stdout.decode().split()[2:]]
    assert [item[:3] for item in layout] == oracle, (text, layout, oracle)
    return oracle


def test(cli, root, fonts):
    compare(cli, root, make_test_ttf(), "CAB", (3, 550, 0), (1, 600, 1), (2, 700, 2))
    print("plain control exact")
    for script in (b"latn", b"DFLT"):
        compare(cli, root, make_test_ttf(gsub=gsub(script)), "CBAB", (3, 550, 0), (3, 550, 2))
    compare(cli, root, make_test_ttf(gsub=gsub(b"cyrl")), "AB", (1, 600, 0), (2, 700, 1))
    compare(cli, root, make_test_ttf(gsub=gsub(extension=True)), "éAB", (0, 500, 0), (3, 550, 2))
    (root / "bounded.ttf").write_bytes(make_test_ttf())
    for cap, code in [(63, 1), (64, 0)]:
        bounded = run_cli(cli, root, ["font-layout", "bounded.ttf", "AB", str(cap)])
        assert bounded.returncode == code, bounded
        if code:
            assert b"LimitExceeded" in bounded.stderr
    for bad in [gsub(last=3), gsub(replacement=4), gsub()[:-1]]:
        (root / "bad.ttf").write_bytes(make_test_ttf(gsub=bad))
        assert run_cli(cli, root, ["font-shape", "bad.ttf", "AB"]).returncode == 1
    for font in fonts:
        compare(cli, root, Path(font).read_bytes(), "office fi fl")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        test(Path(sys.argv[1]).resolve(), Path(tmp), sys.argv[2:])
