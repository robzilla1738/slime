"""Compare slimecsv with Python's strict CSV reader, integer arithmetic, pipes, and limits."""
from collections import Counter
import csv
import io
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time


binary = Path(sys.argv[1] if len(sys.argv) > 1 else "target/slimecsv/bin/slimecsv").resolve()


def run(args, data=b""):
    result = subprocess.run([binary, *args], input=data, capture_output=True, timeout=15)
    if result.returncode:
        raise AssertionError((args, result.returncode, result.stderr[:300]))
    return result.stdout


def reject(args, data, code=None, expect_loc=False, expected_stdout=None):
    result = subprocess.run([binary, *args], input=data, capture_output=True, timeout=15)
    if result.returncode <= 0 or not result.stderr:
        raise AssertionError((args, data[:80], result.returncode, result.stdout[:80], result.stderr[:200]))
    if code is not None and result.returncode != code:
        raise AssertionError((args, result.returncode, code, result.stderr[:200]))
    if expect_loc and (b"at row " not in result.stderr or b"byte " not in result.stderr or b"line " not in result.stderr):
        raise AssertionError(("missing location diagnostic", result.stderr))
    if expected_stdout is not None and result.stdout != expected_stdout:
        raise AssertionError(("unexpected partial stdout", result.stdout, expected_stdout))
    return result


def parse(data):
    return csv.reader(io.StringIO(data.decode(), newline=""), strict=True)


def compare(data):
    rows = parse(data)
    header = next(rows)
    key, amount = header.index('a"b'), header.index("amount")
    counts, totals = Counter(), Counter()
    for row in rows:
        counts[row[key]] += 1
        totals[row[key]] += int(row[amount])
    assert run(["count"], data) == f"{sum(counts.values())}\n".encode()
    assert run(["sum", "amount", "-"], data) == f"{sum(totals.values())}\n".encode()

    groups = parse(run(["group", 'a"b'], data))
    assert next(groups) == ["key", "count"]
    assert sorted(groups) == sorted([k, str(n)] for k, n in counts.items())
    grouped = parse(run(["group-sum", 'a"b', "amount"], data))
    assert next(grouped) == ["key", "count", "total"]
    assert sorted(grouped) == sorted([k, str(n), str(totals[k])] for k, n in counts.items())


assert b"slimecsv" in run(["--help"])
for sub in ("count", "filter", "sum", "group", "group-sum"):
    assert b"slimecsv" in run([sub, "--help"])
assert run(["--version"]) == b"slimecsv 0.1.0\n"

header = b'amount,"a""b",note'
records = [
    b'"+03","a""b",',
    b'-4,"two\r\nlines","a,b"',
    b'0,,"a""b"',
    '7,"\u6771\u4eac, caf\u00e9 \U0001f680",one'.encode(),
    b'12,"word",two',
    b'-15,word,three',
    b'1,"a""b","four\nfive"',
]
compare(header + b"\n")
compare(header)  # header-only without trailing LF
data = b"\r\n".join([header, *records])
compare(data)
assert run(["filter", 'a"b', 'a"b'], data) == b"\n".join([header, records[0], records[-1], b""])
assert run(["filter", 'a"b', ""], data) == header + b"\n" + records[2] + b"\n"
assert run(["filter", 'a"b', "missing"], data) == header + b"\n"
assert run(["filter", 'a"b', 'a"b', "--", "-"], data) == b"\n".join([header, records[0], records[-1], b""])

# Piped composition: filter | group-sum.
filtered = run(["filter", "note", "two"], data)
assert run(["group-sum", 'a"b', "amount"], filtered) == b'key,count,total\n"word",1,12\n'

# Single-column blank line is a 1-empty-field record; empty quoted header is valid.
assert run(["count"], b"k\n\n\n") == b"2\n"
assert run(["group", ""], b'""\n\na\n""\n') == b'key,count\n"",2\n"a",1\n'

# Binary-safe NUL and invalid UTF-8 bytes in count/sum/group/group-sum.
raw_bin = b"k,v\n\x00\xff,10\n\x00\xff,-3\n\xfe\x80,5\n"
assert run(["count"], raw_bin) == b"3\n"
assert run(["sum", "v"], raw_bin) == b"12\n"
assert run(["group-sum", "k", "v"], raw_bin) == b'key,count,total\n"\x00\xff",2,7\n"\xfe\x80",1,5\n'
# Invalid UTF-8 bytes preserved verbatim by filter.
raw_filter = b"k,v\n\xff\xfe,1\nok,2\n"
assert run(["filter", "v", "1"], raw_filter) == b"k,v\n\xff\xfe,1\n"

# Force table growth with SipHash-2-4 and look up every old key across multiple reads.
batch = b"".join(f"{i},customer-{i:05d},ok\n".encode() for i in range(25000))
compare(header + b"\n" + batch * 2)

# Split a doubled quote and CRLF across the initial 256 KiB file read.
prefix = header + b'\n1,x,"'
large = prefix + b"a" * (262143 - len(prefix)) + b'""\n' + b'b' * 300000 + b'"\n'
with tempfile.NamedTemporaryFile() as source:
    source.write(large + b"2,y,end\n")
    source.flush()
    assert run(["filter", 'a"b', "x", source.name]) == large
    assert run(["sum", "amount", source.name]) == b"3\n"
with tempfile.TemporaryDirectory() as tmp:
    dash = Path(tmp) / "-weird.csv"
    dash.write_bytes(b"k,v\na,7\n")
    assert run(["sum", "v", "--", str(dash)]) == b"7\n"

# Exact multiple-of-64 EOF without trailing newline.
exact64 = b"a,b\n1," + b"x" * (64 - 6)
assert len(exact64) == 64
assert run(["count"], exact64) == b"1\n"

# Exact i64 bounds and numeric rejections (exit 5) with location diagnostics.
for bound in (-(2**63), 2**63 - 1, 0):
    value = f"{bound}\n".encode()
    assert run(["sum", "n"], b"n\n" + value) == value
assert run(["sum", "n"], b"n\n-0\n+0\n0000000000000000001\n") == b"1\n"
for bad in (b"", b"+", b"-", b"1.5", b"2x", b"9223372036854775808", b"-9223372036854775809"):
    reject(["sum", "n"], b"n,k\n" + bad + b",x\n", code=5, expect_loc=True)
reject(["sum", "n"], b"n\n9223372036854775807\n1\n", code=5, expect_loc=True)
reject(["sum", "n"], b"n\n-9223372036854775808\n-1\n", code=5, expect_loc=True)
reject(["group-sum", "k", "n"], b"k,n\na,9223372036854775807\nb,-1\na,1\n", code=5, expect_loc=True)
reject(["sum", "n"], b"n,n\n1,2\n", code=3, expect_loc=True)
reject(["group", "absent"], data, code=3, expect_loc=True)
reject(["count"], b"", code=4)
for bad in (b"1", b"1,2,3", b'1,"open', b'1,un"quoted', b'1,"closed"x', b"a\rb", b'a,"b"c', b'a,"b\n', b'a,"b""'):
    reject(["count"], b"a,b\n" + bad, code=4, expect_loc=True)

# Partial filter flush regression: earlier matches < 64 KiB must flush before later format error.
reject(["filter", "k", "hit"], b"k,v\nhit,1\nbad_only_one_col\n", code=4, expect_loc=True,
       expected_stdout=b"k,v\nhit,1\n")

# Exercise opening, closing and escaped quotes at every SIMD block offset.
stream = io.StringIO(newline="")
writer = csv.writer(stream, lineterminator="\r\n")
writer.writerow(["padding", 'a"b', "amount"])
for offset in range(64):
    padding = "x" * ((offset - stream.tell() - 1) % 64)
    writer.writerow([padding, 'one,"two"\r\nthree', offset])
compare(stream.getvalue().encode())

# Broken pipe (EPIPE) exits 0 with zero stderr.
csv_row = b"ERROR,service-01,42,payload-0123456789\n"
csv_hdr = b"level,service,ms,msg\n"
proc = subprocess.Popen([binary, "filter", "level", "ERROR"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
def feed_epipe():
    try:
        proc.stdin.write(csv_hdr)
        for _ in range(16):
            proc.stdin.write(csv_row * 4096)
            proc.stdin.flush()
        proc.stdin.close()
    except (BrokenPipeError, OSError):
        pass
t_ep = threading.Thread(target=feed_epipe, daemon=True)
t_ep.start()
first = proc.stdout.readline()
second = proc.stdout.readline()
proc.stdout.close()
stderr = proc.stderr.read()
rc = proc.wait(timeout=10)
t_ep.join(timeout=5)
assert first == csv_hdr and second == csv_row, (first, second)
assert rc == 0 and stderr == b"", (rc, stderr)

# Slow downstream backpressure pipe preserves exact output.
payload = csv_hdr + csv_row * 4000
proc = subprocess.Popen([binary, "filter", "level", "ERROR"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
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
assert b"".join(chunks) == payload

# Oversized single record > 64 MiB exits 4 cleanly without OOM.
proc = subprocess.Popen([binary, "count"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
def feed_huge():
    try:
        proc.stdin.write(b'col\n"')
        block = b"a" * 65536
        for _ in range(1030):
            proc.stdin.write(block)
        proc.stdin.write(b'"\n')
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

print("Passed slimecsv differential, flag, diagnostic, binary, Unicode, pipe, backpressure, limit and error checks")
