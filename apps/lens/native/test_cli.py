"""Independent sample oracle plus malformed input and stream behavior checks."""
import json
import os
from pathlib import Path
import select
import struct
import subprocess
import sys
import tempfile

binary = Path(sys.argv[1])
fixtures = Path("packages/lens_core/fixtures")
sample = (fixtures / "sample.jsonl").read_bytes()


def fnv(raw, offset, prime, mask):
    for byte in raw:
        offset = ((offset ^ byte) * prime) & mask
    return offset


def oracle(data, levels, component=None, spike=None):
    bins = [0] * 16
    out_of_range = pos = 0
    export = bytearray()
    digest = 0xCBF29CE484222325
    for line, raw in enumerate(data.splitlines(keepends=True), 1):
        row = json.loads(raw)
        payload = raw.rstrip(b"\r\n")
        offset = pos
        pos += len(raw)
        index = (row["ts_ms"] - 1700000000000) // 1000
        if row["level"] not in levels or (component and row["component"] != component):
            continue
        if spike is not None and index != spike:
            continue
        if 0 <= index < len(bins):
            bins[index] += 1
        else:
            out_of_range += 1
        level = ["DEBUG", "INFO", "WARN", "ERROR"].index(row["level"])
        cid = fnv(row["component"].encode(), 2166136261, 16777619, (1 << 32) - 1) or 1
        key = struct.pack("<QQIIQI", line, row["ts_ms"], level, cid, offset, len(payload))
        digest = fnv(key, digest, 1099511628211, (1 << 64) - 1)
        export.extend(payload + b"\n")
    return export, digest, bins, out_of_range


for levels, component, spike in [
    ("DEBUG,INFO,WARN,ERROR", None, None),
    ("ERROR,WARN", "storage", None),
    ("INFO,ERROR", "café-api", None),
    ("DEBUG,INFO,WARN,ERROR", None, 5),
    ("INFO", None, 8),
]:
    args = [binary, "--level", levels]
    if component:
        args.extend(["--component", component])
    if spike is not None:
        args.extend(["--spike", str(spike)])
    result = subprocess.run(args, input=sample, capture_output=True, check=True)
    export, digest, bins, outside = oracle(sample, levels.split(","), component, spike)
    assert export == result.stdout
    summary = json.loads(result.stderr)
    assert int(summary["selection_digest"]) == digest, summary
    assert summary["bins"] == bins and summary["out_of_range"] == outside
    assert summary["matched_export_bytes"] == len(export)
    assert summary["matched_rows"] == sum(bins) + outside

edge = subprocess.run([binary, "--summary", fixtures / "edge_cases.jsonl"], capture_output=True)
assert edge.returncode == 3
errors = [json.loads(line) for line in edge.stderr.splitlines()]
assert len(errors) == 22 and json.loads(edge.stdout)["valid"] == 6
assert errors[2]["line_num"] == 6 and errors[2]["error_byte_offset"] == 306

first = sample.splitlines()[0]
maximum = first.ljust(65536, b" ")
result = subprocess.run([binary], input=maximum + b"\r\n" + maximum + b"!!\n" + first, capture_output=True)
assert result.returncode == 3 and result.stdout == maximum + b"\n" + first + b"\n"
diagnostic = json.loads(result.stderr.splitlines()[0])
assert diagnostic["status"] == 2 and diagnostic["error_byte_offset"] == 65538 + 65536

# A split scalar in an open pipe must yield the first match without EOF.
with subprocess.Popen([binary], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as child:
    line = next(raw for raw in sample.splitlines() if "日本語".encode() in raw) + b"\n"
    cut = line.index("日".encode()) + 1
    os.write(child.stdin.fileno(), line[:cut])
    assert not select.select([child.stdout], [], [], .1)[0]
    os.write(child.stdin.fileno(), line[cut:])
    assert select.select([child.stdout], [], [], 10)[0]
    assert child.stdout.readline() == line
    child.stdin.close()
    assert child.wait(timeout=10) == 0

with tempfile.TemporaryFile() as source:
    source.write((first + b"\n") * 100000)
    source.seek(0)
    with subprocess.Popen([binary], stdin=source, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as child:
        assert child.stdout.readline() == first + b"\n"
        child.stdout.close()
        assert child.wait(timeout=10) == 0
        assert not child.stderr.read()
print("Lens CLI matched independent digests, bins, diagnostics and canonical bytes. Pipes passed.")
