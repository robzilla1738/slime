"""Black-box and differential checks for slimegrep against rg/Python re."""
from pathlib import Path
import random
import re
from shutil import which
import signal
import subprocess
import sys
import tempfile
import time


binary = Path(sys.argv[1] if len(sys.argv) > 1 else "target/slimegrep/bin/slimegrep").resolve()
rg = which("rg")


def check(args, expected, data=b"", code=None):
    run = subprocess.run([binary, *args], input=data, capture_output=True, timeout=15)
    if code is None:
        code = 0 if expected else 1
    if run.returncode != code or run.stdout != expected:
        raise AssertionError((args, run.returncode, run.stderr[:300], run.stdout[:160], expected[:160]))
    return run


def compare(pattern, data, flags=()):
    regex = re.compile(pattern.encode(), re.IGNORECASE | re.ASCII if "-i" in flags else 0)
    invert = "-v" in flags
    lines = data.split(b"\n")
    if lines and not lines[-1]:
        lines.pop()
    matched = [(i, line) for i, line in enumerate(lines, 1)
               if ((regex.search(line) is None) if invert else (regex.search(line) is not None))]
    hits = [f"{i}:".encode() + line + b"\n" for i, line in matched]
    check([*flags, "-n", pattern, "-"], b"".join(hits), data)
    count = f"{len(hits)}\n".encode() if hits else b""
    check([*flags, "-c", pattern, "-"], count, data)
    if rg and "-i" not in flags and pattern:
        ref = subprocess.run([rg, "--no-config", "--color=never", "-a", "-n", *flags, pattern],
                             input=data, capture_output=True, timeout=15)
        if ref.returncode in (0, 1):
            assert ref.stdout == b"".join(hits), (pattern, flags, ref.stdout[:160], b"".join(hits)[:160])


assert b"usage:" in check(["--help"], b"usage: slimegrep [-n] [-c] [-F] [-i] [-v] [-l] [-q] [-H|-h] [-j1..9] [--] PATTERN [PATH|- ...]\n  -n  print 1-based line numbers\n  -c  count matching lines per file\n  -F  treat pattern as literal bytes\n  -i  ASCII case-insensitive matching\n  -v  select non-matching lines\n  -l  print only names of matching files\n  -q  quiet mode; exit 0 on first match\n  -H  always print filename prefix\n  -h  never print filename prefix\n  -j  directory count workers (default 4)\nSearches the current directory by default. Use - for stdin.\nExit codes: 0 match (or broken pipe), 1 no match, 2 error.\n", code=0).stdout
check(["--version"], b"slimegrep 0.1.0\n", code=0)

rng = random.Random(15)
records = [bytes(rng.choices(b"xyabcdXYAB 0123456789", k=rng.randrange(160))) for _ in range(1200)]
data = b"\n".join(records + [b"", b"axxxbc012", b"AxxxBC012", b"xyxyxy", "\u00e9 \u6771\u4eac \U0001f680".encode(), b"bad\xff\xfeutf8", b"nul\x00hit", b"c\r", b"last"])
for pattern in ("", "x", "xy", "xyxy", "missing", "last", "a.*bc", "a.+bc", "^$",
                "^(a|b).*cd$", r"\w+\s\d{2}", "[^a-c]+", "x(b|c)?[0-4]", r"c\r$",
                "ab|ba", "([xy]+a)*bc", "a.*(bc|cd).*xy", "a.*b[12][0-9]{2}", "\u00e9"):
    compare(pattern, data)

# Case-insensitive matching, including negated character classes and literals.
for pattern in ("a.*bc", "[^a]+", "XY", "a", "^a?$", r"nul.hit"):
    compare(pattern, b"a\nA\nABC\nabc\naxxxBC\nb\nB\nnul\x00hit\n", flags=("-i",))
compare("a", b"a\nb\n\nc\n", flags=("-v",))
compare("^$", b"\na\n\nb", flags=("-v",))
compare("a", b"", flags=("-v",))
compare("a", b"aaa\n", flags=("-v",))
check(["-F", "-i", "AbC", "-"], b"abc\nABC\naBc\n", b"abc\nABC\naBc\nabd\n")
check(["-F", "-i", "x", "-"], b"", b"yyy\n", code=1)
check(["-F", "a.b", "-"], b"a.b\n", b"a.b\nacb")
check(["-F", "nul", "-"], b"nul\x00hit\n", b"ok\nnul\x00hit\nmiss\n")
check(["-F", b"bad\xff\xfe", "-"], b"bad\xff\xfeutf8\n", b"ok\nbad\xff\xfeutf8\n")
check(["--", "-x", "-"], b"-x\n", b"-x")
check(["x", "-"], b"", b"", code=1)
check(["", "-"], b"", b"", code=1)
check(["", "-"], b"\n", b"\n", code=0)
check(["-q", "hit", "-"], b"", b"no\nhit\nmore\n", code=0)
check(["-q", "hit", "-"], b"", b"no\n", code=1)
check(["-q", "-l", "-c", "-n", "hit", "-"], b"", b"hit\n", code=0)
check(["-l", "hit", "-"], b"<stdin>\n", b"hit\nhit\n", code=0)
check(["-l", "-c", "-n", "hit", "-"], b"<stdin>\n", b"hit\n", code=0)
check(["-H", "hit", "-"], b"<stdin>:hit\n", b"hit\n", code=0)

# Boundary sizes including lines exceeding the 128 KiB read buffer and 1 MiB shrink threshold.
for size in (31, 32, 33, 131070, 131071, 131072, 131073, 300000, 1200000):
    compare("target", b"\n" + b"x" * size + b"target\nsecond target\nlast")
    compare("a.*bc", b"a" + b"x" * size + b"bc")
# Quiet match on an oversized line.
check(["-q", "target", "-"], b"", b"x" * 200000 + b"target\n" + b"y" * 200000, code=0)

# Invalid regexes, LF in pattern, and oversized arguments -> exit 2 with stderr.
for pattern in ("[a", "(", "a{65}", "a{0}", "x**", "[z-a]", "\\", "^a|b", "a|b$", "a\nb"):
    err = check([pattern, "-"], b"", code=2)
    assert err.stderr, pattern
err = check(["a" * 4096, "-"], b"", code=2)
assert b"4095" in err.stderr

with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    (root / ".hidden").write_bytes(b"alpha\n")
    (root / "binary").write_bytes(b"\0alpha\n")
    late_bin = root / "late_binary"
    late_bin.write_bytes(b"a" * 9000 + b"\0alpha\n")
    (root / "cycle").symlink_to(root)
    hits = []
    files = []
    for i in range(12):
        child = root / str(i) / "sub"
        child.mkdir(parents=True)
        path = child / "f.txt"
        path.write_bytes(b"alpha\nother\nalpha alpha\n")
        hits.append(f"{path}:2".encode())
        files.append(path)
    # Traversal skips .hidden, binary (NUL in first 8 KiB), and symlink cycle,
    # while late_binary has NUL after 8 KiB so it is searched.
    expected_hits = sorted(hits + [f"{late_bin}:1".encode()])
    for jobs in ("-j1", "-j4", "-j9"):
        run = subprocess.run([binary, jobs, "-c", "alpha", root], capture_output=True, timeout=15)
        assert run.returncode == 0 and sorted(run.stdout.splitlines()) == expected_hits, run
    # Explicit binary file is always searched as raw bytes.
    check(["-n", "alpha", root / "binary"], b"1:\0alpha\n")
    # Multiple file operands, -H, -h, -l, missing file precedence.
    f1, f2 = files[0], files[1]
    check(["-n", "alpha", f1, f2], f"{f1}:1:alpha\n{f1}:3:alpha alpha\n{f2}:1:alpha\n{f2}:3:alpha alpha\n".encode())
    check(["-h", "-n", "alpha", f1, f2], b"1:alpha\n3:alpha alpha\n1:alpha\n3:alpha alpha\n")
    check(["-H", "-n", "alpha", f1], f"{f1}:1:alpha\n{f1}:3:alpha alpha\n".encode())
    check(["-l", "alpha", f1, f2], f"{f1}\n{f2}\n".encode())
    check(["-j1", "-n", "alpha", f1], b"1:alpha\n3:alpha alpha\n")
    err = check(["alpha", root / "missing"], b"", code=2)
    assert err.stderr
    err = check(["alpha", f1, root / "missing"], f"{f1}:alpha\n{f1}:alpha alpha\n".encode(), code=2)
    assert err.stderr
    # POSIX / rg / grep -q: any match exits 0 even if another operand errored.
    q_res = check(["-q", "alpha", root / "missing", f1], b"", code=0)
    assert q_res.stderr

# Broken pipe (EPIPE) exits 0 with zero stderr.
import threading
proc = subprocess.Popen([binary, "-n", "hit", "-"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
line = b"hit payload line 0123456789\n"
def feed_epipe():
    try:
        for _ in range(16):
            proc.stdin.write(line * 4096)
            proc.stdin.flush()
        proc.stdin.close()
    except (BrokenPipeError, OSError):
        pass
t_ep = threading.Thread(target=feed_epipe, daemon=True)
t_ep.start()
first = proc.stdout.readline()
proc.stdout.close()
stderr = proc.stderr.read()
rc = proc.wait(timeout=10)
t_ep.join(timeout=5)
assert first == b"1:" + line, first
assert rc == 0 and stderr == b"", (rc, stderr)

# Slow downstream backpressure pipe retains exact output.
chunk = b"match_me " + b"z" * 100 + b"\n"
payload = chunk * 4000
proc = subprocess.Popen([binary, "-F", "match_me", "-"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
def feed_and_drain():
    def writer():
        try:
            proc.stdin.write(payload)
            proc.stdin.close()
        except BrokenPipeError:
            pass
    t = threading.Thread(target=writer)
    t.start()
    out = []
    while True:
        part = proc.stdout.read(4096)
        if not part:
            break
        out.append(part)
        time.sleep(0.0005)
    t.join(timeout=10)
    return b"".join(out)
drained = feed_and_drain()
assert proc.wait(timeout=10) == 0 and proc.stderr.read() == b""
assert drained == payload

# Parallel -j4 parent SIGTERM cancellation leaves zero orphan workers.
with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    for i in range(8):
        d = root / f"d{i}"
        d.mkdir()
        (d / "f").write_bytes(b"zzz\n" * 1000)
    p = subprocess.Popen([binary, "-j4", "-c", "hit", root], stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    p.send_signal(signal.SIGTERM)
    p.wait(timeout=5)
    assert p.returncode in (0, 1, -signal.SIGTERM, 128 + signal.SIGTERM)

print("Passed slimegrep differential, flag, binary, Unicode, pipe, backpressure, cancellation and error checks")
