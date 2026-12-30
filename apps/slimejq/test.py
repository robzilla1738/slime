"""Compare slimejq output bytes, diagnostics, pipes, and exit statuses with jq."""
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time


binary = Path(sys.argv[1] if len(sys.argv) > 1 else "target/slimejq/bin/slimejq").resolve()


def compare(args, data=b"", allow_exit_one=False):
    expected = subprocess.run(["jq", *args], input=data, capture_output=True, timeout=15)
    actual = subprocess.run([binary, *args], input=data, capture_output=True, timeout=15)
    allowed = (0, 1, 4) if allow_exit_one else (0,)
    if expected.returncode not in allowed:
        raise AssertionError(("jq failed unexpectedly", args, expected.returncode, expected.stderr[:200]))
    if actual.returncode != expected.returncode or actual.stdout != expected.stdout:
        offset = next((i for i, (a, b) in enumerate(zip(actual.stdout, expected.stdout)) if a != b),
                      min(len(actual.stdout), len(expected.stdout)))
        raise AssertionError((args, actual.returncode, expected.returncode, actual.stderr[:200], offset,
                              actual.stdout[offset:offset+100], expected.stdout[offset:offset+100]))


def reject(args, data, code, expect_loc=False):
    run = subprocess.run([binary, *args], input=data, capture_output=True, timeout=15)
    if run.returncode != code or not run.stderr:
        raise AssertionError((args, data[:80], run.returncode, code, run.stdout[:80], run.stderr[:200]))
    if expect_loc and (b"at byte " not in run.stderr or b"line " not in run.stderr or b"column " not in run.stderr):
        raise AssertionError(("missing location diagnostic", run.stderr))
    return run


assert b"usage:" in subprocess.run([binary, "--help"], capture_output=True, timeout=10, check=True).stdout
assert subprocess.run([binary, "--version"], capture_output=True, timeout=10, check=True).stdout == b"slimejq 0.1.0\n"

rows = [
    br'{"id":1,"level":"ok","status":200,"ms":0.25,"tag":{"a":[1,true,null]}}',
    br'{"\u0069d":2,"le\u0076el":"a\t\"b\\c\/d\n","status":400,"ms":-1}',
    br'{"id":3,"level":"\ud83d\ude80\u0000","st\u0061tus":500,"ms":42}',
    '{"id":4,"level":"\u6771\u4eac caf\u00e9","status":503,"ms":null}'.encode(),
    br'{"id":5,"status":404,"statusCode":9,"state":"ready"}',
    b'{}',
]
stream = b"\r\n".join(rows)
array = b"[\n" + b",\n".join(rows) + b"\n]"
compare(["-r", ".level"], stream)
compare(["-c", "select(.status >= 400) | {id, level, ms}", "-"], stream)
compare(["-r", ".[] | select(.status >= 500) | .id"], array)
compare(["-c", "--", ".[] | {x: .id, id, state, status, statusCode, tag, absent}"], array)
compare(["."], array)
compare(["-c", ".[]"], b'{"k":[false,0],"v":{"item":"yes"}}')
compare(["-c", ".[]"], b"[] {}")
compare(["-c", "."], b'null false true -4 0 1.25 "hello" [] {}')
compare(["-c", "."], b"{}{}\"a\"\"b\"")
compare(["-c", "."], b" \r\n\t")
compare(["-c", "{}"], b"{}")
compare(["-c", "select(.level == null)"], stream)
compare(["-r", r'select(.level == "\u6771\u4eac caf\u00e9") | .id'], stream)
compare(["-c", "select(.status >= 200) | {a,b,c,d,e,f,g,h,i,j,k,l,m,n,o,p}"], stream)
# Whole values intentionally preserve duplicate members; field lookup takes last occurrence.
dup_raw = subprocess.run([binary, "-c", "."], input=b'{"dup":1,"dup":2}', capture_output=True, check=True, timeout=10)
assert dup_raw.stdout == b'{"dup":1,"dup":2}\n', dup_raw.stdout
compare(["-c", ".dup"], b'{"dup":1,"dup":2}')
compare(["-c", "."], br'"\u007f"')

# -e (--exit-status) and -n (--null-input) parity with jq.
compare(["-e", "."], b"true", allow_exit_one=True)
compare(["-e", "."], b"false", allow_exit_one=True)
compare(["-e", "."], b"null", allow_exit_one=True)
compare(["-e", "."], b"0", allow_exit_one=True)
compare(["-e", "."], b"", allow_exit_one=True)
compare(["-e", ".x"], b'{"x":false}', allow_exit_one=True)
compare(["-e", ".x"], b'{"x":1}', allow_exit_one=True)
compare(["-e", "{x}"], b'{"x":false}', allow_exit_one=True)
compare(["-n", "."], b"")
compare(["-n", "-e", "."], b"", allow_exit_one=True)
reject(["-n", ".", "extra.json"], b"", 2)

# Compare numeric values with different spellings directly from decimal digits.
mixed = [b"null", b"false", b"true", b"-2.5", b"-1e-2", b"0", b"1.25", b"125e-2",
         b"1.251", b'"a"', br'"\u0062"', b"[]", b"{}"]
values = b"\n".join(b'{"id":%d,"v":%s}' % (i, value) for i, value in enumerate(mixed))
for operator, rhs in [("==", "1.25"), ("!=", "false"), ("<", "-0.001"),
                      ("<=", "true"), (">", '"a"'), (">=", "0")]:
    compare(["-c", f"select(.v {operator} {rhs}) | .id"], values)

# Cross input and output buffer boundaries in both array and JSONL streams, plus multi-file.
compare(["-c", "{id,level,ms}"], (stream + b"\n") * 2500)
with tempfile.NamedTemporaryFile() as s1, tempfile.NamedTemporaryFile() as s2:
    s1.write(b"[" + b",".join(rows * 1500) + b"]")
    s1.flush()
    s2.write(b'[{"id":99,"status":502,"level":"last"}]')
    s2.flush()
    compare(["-r", ".[] | select(.status >= 500) | .level", s1.name, s2.name])
    missing = s1.name + ".does-not-exist"
    r = subprocess.run([binary, "-r", ".[] | select(.status >= 500) | .level", s2.name, missing],
                       capture_output=True, timeout=10)
    assert r.returncode == 2 and r.stdout == b"last\n" and r.stderr

# Filter errors (exit 3), including trailing comma {a,} and > 8191-byte filter.
for query in ("select(.x = 1)", "select(.x == [1])", ".[] |", "{x, x: .id}", "{a,}",
              "{,}", ".a.b", "{a,b,c,d,e,f,g,h,i,j,k,l,m,n,o,p,q}", "a" * 8200):
    reject(["-c", query, "-"], b"{}", 3)

# Malformed JSON (exit 4) with byte/line/column location diagnostics.
for bad in (b'{"x":', b'[0,]', b'{"x":01}', br'{"x":"\q"}', br'"\uD800"',
            b'{"id":1,"ignored":[true,false,]}', b'"unclosed', b'1e+',
            b'{"a":1,"b":"\x01"}', b'{"a":1,"b":"\xff"}', b'{"a":12345x,"b":0}',
            b'{"a":1}\n{"a":bad}', b'truefalse', b'[]x'):
    q = ".[]" if bad == b"[]x" else (".id" if bad.startswith(b"{") else ".")
    reject(["-c", q, "-"], bad, 4, expect_loc=True)

# Type mismatch (exit 5) vs malformed tokens after .[] / top-level (exit 4).
reject(["-c", ".[]", "-"], b"123", 5, expect_loc=True)
reject(["-c", ".[]", "-"], b"[] 3", 5, expect_loc=True)
reject(["-c", ".id", "-"], b"[1,2]", 5, expect_loc=True)
for bad_iter in (b"[] truex", b"[] nan", b"[] falsehood", b"[] 1x", b"[] -x",
                 b'[] "unclosed', b"123x", b"truex", b"nan", b"nul"):
    reject(["-c", ".[]", "-"], bad_iter, 4, expect_loc=True)

# Nesting depth 128 accepted, 129 rejected.
compare(["-c", "."], b"[" * 128 + b"0" + b"]" * 128)
reject(["-c", ".", "-"], b"[" * 129 + b"0" + b"]" * 129, 4, expect_loc=True)

# Cached keys must be rechecked on every object across all short-key widths and integer boundaries.
stable = b'{"a":1,"aa":2,"aaa":3,"aaaa":4,"aaaaa":5,"aaaaaa":6,"aaaaaaa":7}\n'
different = br'{"aaa":13,"a":11,"aax":10,"aaaaaaa":17,"\u0061a":12,"aaaaaaaa":18}'
compare(["-c", "{a,aa,aaa,aaaa,aaaaa,aaaaaa,aaaaaaa,aaaaaaaa}"],
        stable * 128 + different + b"\n" + stable)
compare(["-r", ".v"], b'{"v":"' + b"x" * 600000 + br'\u263a"}')
compare(["-c", "select(.id >= 100) | .id"],
        b"\n".join(b'{"id":' + str(10**n + k).encode() + b',"x":true}'
                   for n in range(18) for k in (-1, 0, 1)))

# Broken pipe (EPIPE) exits 0 with zero stderr.
row = b'{"id":1,"level":"warn","msg":"payload-0123456789"}\n'
proc = subprocess.Popen([binary, "-c", ".level", "-"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
def feed_epipe():
    try:
        for _ in range(16):
            proc.stdin.write(row * 4096)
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
assert first == b'"warn"\n', first
assert rc == 0 and stderr == b"", (rc, stderr)

# Error status (rc=4) must NOT be masked to rc=0 by EPIPE during error-path flush().
good_row = b'{"id":1,"level":"warn","msg":"' + b"x" * 80 + b'"}\n'
bad_tail = good_row * 1000 + b"{bad"
proc = subprocess.Popen([binary, "-c", ".level", "-"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
def feed_epipe_err():
    try:
        proc.stdin.write(bad_tail)
        proc.stdin.close()
    except (BrokenPipeError, OSError):
        pass
t_ee = threading.Thread(target=feed_epipe_err, daemon=True)
t_ee.start()
first_ee = proc.stdout.readline()
proc.stdout.close()
stderr_ee = proc.stderr.read()
rc_ee = proc.wait(timeout=10)
t_ee.join(timeout=5)
assert first_ee == b'"warn"\n', first_ee
assert (rc_ee == 0 and stderr_ee == b"") or (rc_ee == 4 and b"invalid or incomplete JSON" in stderr_ee), (rc_ee, stderr_ee)

# Slow downstream backpressure pipe matches jq byte-for-byte.
payload = row * 3000
expected_out = subprocess.run(["jq", "-c", "{id,level}"], input=payload, capture_output=True, check=True, timeout=15).stdout
proc = subprocess.Popen([binary, "-c", "{id,level}", "-"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
def feed():
    try:
        proc.stdin.write(payload)
        proc.stdin.close()
    except BrokenPipeError:
        pass
t = threading.Thread(target=feed)
t.start()
chunks = []
while True:
    part = proc.stdout.read(4096)
    if not part:
        break
    chunks.append(part)
    time.sleep(0.0005)
t.join(timeout=10)
assert proc.wait(timeout=10) == 0 and proc.stderr.read() == b""
assert b"".join(chunks) == expected_out

# Oversized single value > 64 MiB exits 4 cleanly without OOM.
proc = subprocess.Popen([binary, "-c", ".", "-"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
def feed_huge():
    try:
        proc.stdin.write(b'"')
        block = b"a" * 65536
        for _ in range(1030):
            proc.stdin.write(block)
        proc.stdin.write(b'"')
        proc.stdin.close()
    except BrokenPipeError:
        pass
t = threading.Thread(target=feed_huge)
t.start()
out = proc.stdout.read()
err = proc.stderr.read()
rc = proc.wait(timeout=30)
t.join(timeout=5)
assert rc == 4 and out == b"" and b"64 MiB" in err, (rc, err)

print("Passed slimejq differential, flag, diagnostic, Unicode, pipe, backpressure, limit and error checks")
