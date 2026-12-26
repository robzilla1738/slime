"""Compare the native Slime CLI with Python's CSV reader and integer arithmetic."""
from collections import Counter
import csv
import io
from pathlib import Path
import subprocess
import sys
import tempfile


binary = Path(sys.argv[1] if len(sys.argv) > 1 else "target/slimecsv/bin/slimecsv").resolve()


def run(args, data=b""):
    result = subprocess.run([binary, *args], input=data, capture_output=True, timeout=10)
    if result.returncode:
        raise AssertionError((args, result.returncode, result.stderr[:200]))
    return result.stdout


def reject(args, data):
    result = subprocess.run([binary, *args], input=data, capture_output=True, timeout=10)
    if result.returncode <= 0 or not result.stderr:
        raise AssertionError((args, data[:80], result.returncode, result.stdout[:80]))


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
header = b'amount,"a""b",note'
records = [
    b'"+03","a""b",',
    b'-4,"two\r\nlines","a,b"',
    b'0,,"a""b"',
    '7,"東京, café",one'.encode(),
    b'12,"word",two',
    b'-15,word,three',
    b'1,"a""b","four\nfive"',
]
compare(header + b"\n")
data = b"\r\n".join([header, *records])
compare(data)
assert run(["filter", 'a"b', 'a"b'], data) == b"\n".join([header, records[0], records[-1], b""])
assert run(["filter", 'a"b', ""], data) == header + b"\n" + records[2] + b"\n"
assert run(["filter", 'a"b', "missing"], data) == header + b"\n"

# Force table growth, then look up every old key again across multiple reads.
batch = b"".join(f"{i},customer-{i:05d},ok\n".encode() for i in range(12000))
compare(header + b"\n" + batch * 2)

# Split a doubled quote across the initial 256 KiB file read.
prefix = header + b'\n1,x,"'
large = prefix + b"a" * (262143 - len(prefix)) + b'""\n' + b'b' * 300000 + b'"\n'
with tempfile.NamedTemporaryFile() as source:
    source.write(large + b"2,y,end\n")
    source.flush()
    assert run(["filter", 'a"b', "x", source.name]) == large
    assert run(["sum", "amount", source.name]) == b"3\n"

for bound in (-(2**63), 2**63 - 1):
    value = f"{bound}\n".encode()
    assert run(["sum", "n"], b"n\n" + value) == value
for bad in (b"", b"+", b"1.5", b"2x", b"9223372036854775808", b"-9223372036854775809"):
    reject(["sum", "n"], b"n,k\n" + bad + b",x\n")
reject(["sum", "n"], b"n\n9223372036854775807\n1\n")
reject(["sum", "n"], b"n\n-9223372036854775808\n-1\n")
reject(["group-sum", "k", "n"], b"k,n\na,9223372036854775807\nb,-1\na,1\n")
reject(["sum", "n"], b"n,n\n1,2\n")
reject(["group", "absent"], data)
reject(["count"], b"")
for bad in (b"1", b"1,2,3", b'1,"open', b'1,un"quoted', b'1,"closed"x'):
    reject(["count"], b"a,b\n" + bad + b"\n")

# Exercise opening, closing and escaped quotes at every SIMD block offset.
stream = io.StringIO(newline="")
writer = csv.writer(stream, lineterminator="\r\n")
writer.writerow(["padding", 'a"b', "amount"])
for offset in range(64):
    padding = "x" * ((offset - stream.tell() - 1) % 64)
    writer.writerow([padding, 'one,"two"\r\nthree', offset])
compare(stream.getvalue().encode())
for bad in (b'a\rb', b'a,"b"c', b'a,"b\n', b'a,"b""'):
    reject(["count"], b"a,b\n" + bad)

print("Passed CSV differential, streaming and error checks")
