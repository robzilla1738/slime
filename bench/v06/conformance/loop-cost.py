"""Compare two preserved Slime compilers on complete CLI checks of loop-carried borrows."""
import argparse
import hashlib
import json
from pathlib import Path
import platform
import runpy
import statistics
import subprocess
import tempfile


loans = runpy.run_path(str(Path(__file__).with_name("loan-cost.py")))
run, digest = loans["run"], loans["digest"]
PAIR = "view struct Pair { first: str, second: str }"
INIT = "Pair { first: a.as_str(), second: a.as_str() }"
BODIES = {
    "inert": "let v{i} = j + {i}usize\nif flag {{ count += v{i} }}",
    "string": "let v{i} = a.as_str().trim()\nif flag {{ count += v{i}.len() }}",
    "fields": "if flag {{ p.first = b.as_str() }}\ncount += p.first.len()",
    "carried": ("let v{i} = p.second.trim()\np.first = v{i}\n"
                "if flag {{ p.second = b.as_str() }}\ncount += p.first.len()"),
}


def compound(workload, count):
    lines = [PAIR]
    for n in range(count):
        lines.extend([f"fn scan{n}(a: String, b: String, flag: bool) -> usize {{", "let mut count = 0usize"])
        if workload in ("fields", "carried"):
            lines.append(f"let mut p = {INIT}")
        lines.append("for j in 0usize..8usize {")
        lines.extend(BODIES[workload].format(i=i) for i in range(6))
        lines.extend(["}", "count", "}"])
    return "\n".join(lines) + "\n"


def chain(count, mutation=""):
    lines = [PAIR, "fn scan(a: String, mut b: String) -> bool {"]
    lines.extend(f"let mut p{i} = {INIT}" for i in range(count))
    # Each iteration moves b's loan one slot closer to the final read.
    lines.append(f"for j in 0usize..{count}usize {{")
    lines.extend(f"p{i}.first = p{i+1}.first" for i in range(count - 1))
    lines.extend([f"p{count-1}.first = b.as_str()", "}", mutation, 'p0.first == "ok"', "}"])
    return "\n".join(lines) + "\n"


def cases():
    for count in (16, 64, 128, 256):
        yield {"workload": "chain", "links": count}, chain(count)
    for count in (20, 120):
        for workload in BODIES:
            yield {"workload": workload, "loops": count}, compound(workload, count)


def check_conflict(compilers, source):
    data = chain(256, "b.clear()").encode()
    source.write_bytes(data)
    expected = {"E0404": data.index(b"b.clear()"), "E0409": data.rindex(b"p0.first")}
    for compiler in compilers:
        result = subprocess.run([compiler, "check", source, "--json"], stdout=subprocess.PIPE)
        errors = [(d["code"], d["primary_span"]["start_byte"]) for d in json.loads(result.stdout)
                  if d["severity"] == "error"]
        if result.returncode != 1 or sorted(errors) != sorted(expected.items()):
            raise RuntimeError(f"{compiler}: expected {expected}, got {result.stdout!r}")
    return {"links": 256, "source": verified_digest(source, data), "error_offsets": expected}


def verified_digest(source, data):
    expected = hashlib.sha256(data).hexdigest()
    if digest(source) != expected:
        raise RuntimeError(f"{source} changed during measurement")
    return expected


def measure(compilers):
    hashes = list(map(digest, compilers))
    if hashes[0] == hashes[1]:
        raise SystemExit("supply distinct compiler binaries")
    report = {"platform": platform.platform(), "compilers": hashes, "groups": []}
    with tempfile.TemporaryDirectory() as directory:
        source = Path(directory) / "loops.slime"
        output = Path(directory) / "diagnostics.json"
        report["conflict"] = check_conflict(compilers, source)
        for case, program in cases():
            data = program.encode()
            source.write_bytes(data)
            warmups = [run(compiler, source, output) for compiler in compilers]
            samples = [{"compiler": i, **run(compilers[i], source, output)}
                       for i in (0, 1, 1, 0) * 2]
            medians = [{key: statistics.median(s[key] for s in samples if s["compiler"] == i)
                        for key in ("ns", "rss_bytes")} for i in range(2)]
            report["groups"].append({**case, "source": verified_digest(source, data),
                                     "warmups": warmups, "samples": samples, "medians": medians})
    if hashes != list(map(digest, compilers)):
        raise RuntimeError("compiler changed during measurement")
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compilers", nargs=2)
    print(json.dumps(measure(parser.parse_args().compilers), indent=2))
