"""Black-box checks for the native Slime executable."""
from pathlib import Path
import random
import re
import subprocess
import sys
import tempfile


binary = Path(sys.argv[1] if len(sys.argv) > 1 else "target/slimegrep/bin/slimegrep").resolve()


def check(args, expected, data=b"", code=None):
    run = subprocess.run([binary, *args], input=data, capture_output=True, timeout=10)
    if code is None:
        code = 0 if expected else 1
    if run.returncode != code or run.stdout != expected:
        raise AssertionError((args, run.returncode, run.stderr, run.stdout[:160], expected[:160]))


def compare(pattern, data):
    regex = re.compile(pattern.encode())
    lines = data.split(b"\n")
    if not lines[-1]:
        lines.pop()
    hits = [f"{i}:".encode() + line + b"\n"
            for i, line in enumerate(lines, 1) if regex.search(line)]
    check(["-n", pattern, "-"], b"".join(hits), data)
    count = f"{len(hits)}\n".encode() if hits else b""
    check(["-c", pattern, "-"], count, data)


rng = random.Random(15)
records = [bytes(rng.choices(b"xyabcd 0123456789", k=rng.randrange(160))) for _ in range(1200)]
data = b"\n".join(records + [b"", b"axxxbc012", b"xyxyxy", b"\xc3\xa9", b"c\r", b"last"])
for pattern in ("", "x", "xy", "xyxy", "missing", "last", "a.*bc", "a.+bc", "^$",
                "^(a|b).*cd$", r"\w+\s\d{2}", "[^a-c]+", "x(b|c)?[0-4]", r"c\r$",
                "ab|ba", "([xy]+a)*bc", "a.*(bc|cd).*xy", "a.*b[12][0-9]{2}"):
    compare(pattern, data)

for size in (31, 32, 33, 131070, 131071, 131072, 131073, 300000):
    compare("target", b"\n" + b"x" * size + b"target\nsecond target\nlast")
    compare("a.*bc", b"a" + b"x" * size + b"bc")
check(["-F", "a.b", "-"], b"a.b\n", b"a.b\nacb")
check(["--", "-x", "-"], b"-x\n", b"-x")
check(["x", "-"], b"")
for pattern in ("[a", "(", "a{65}", "x**", "[z-a]", "\\"):
    check([pattern, "-"], b"", code=2)

with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    (root / ".hidden").write_bytes(b"alpha\n")
    (root / "binary").write_bytes(b"\0alpha\n")
    (root / "cycle").symlink_to(root)
    hits = []
    for i in range(12):
        child = root / str(i) / "sub"
        child.mkdir(parents=True)
        path = child / "f.txt"
        path.write_bytes(b"alpha\nother\nalpha alpha\n")
        hits.append(f"{path}:2".encode())
    for jobs in ("-j1", "-j4"):
        run = subprocess.run([binary, jobs, "-c", "alpha", root], capture_output=True, timeout=10)
        assert run.returncode == 0 and sorted(run.stdout.splitlines()) == sorted(hits), run
    check(["-j", "1", "-n", "alpha", path], b"1:alpha\n3:alpha alpha\n")
    check(["alpha", root / "missing"], b"", code=2)
print("Passed literal, regex, streaming, traversal and CLI checks")
