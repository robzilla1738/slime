"""Check byte clustering and pre-substitution budgets on multibyte text."""
import sys
from pathlib import Path
from test_d09_codecs_gpu import run_cli

cli, font = sys.argv[1:]
def layout(text, limit):
    path = Path(font).resolve()
    return run_cli(str(Path(cli).resolve()), path.parent, ["font-layout", path.name, text, str(limit)])

# Astral scalar consumes four bytes but one layout slot. No adjacent
# ligature candidates. Missing glyphs must still carry original clusters.
text = "Z💡ñ7"
ok = layout(text, 128)
assert ok.returncode == 0, ok
assert [int(g.split(":")[2]) for g in ok.stdout.decode().split()[2:]] == [0, 1, 5, 7], ok
short = layout(text, 127)
assert short.returncode == 1 and b"LimitExceeded" in short.stderr, short
empty = layout("", 0)
assert empty.returncode == 0 and empty.stdout.strip() == b"OK count=0", empty
