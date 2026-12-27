"""Measure end-to-end VM callback scaling with and without unrelated functions."""

import argparse
from hashlib import sha256
import json
from pathlib import Path
import platform
from statistics import median
import subprocess
from time import perf_counter_ns


def digest(path):
    return sha256(path.read_bytes()).hexdigest()


def compare(before, after, out):
    out.mkdir(parents=True)
    binaries = {"before": before.resolve(), "after": after.resolve()}
    hashes = {label: digest(path) for label, path in binaries.items()}
    if hashes["before"] == hashes["after"]:
        raise ValueError("Choose different compiler builds")
    body = Path(__file__).with_name("retain.slime").read_text()
    # The callback increments each surviving n before comparing n < 10001.
    expected = sum(n + 10 < 10001 for n in range(10000))
    report = dict(platform=platform.platform(), compilers=hashes, expected=expected, trials=[])
    for count in (0, 2000):
        path = out / f"retain_{count}.slime"
        path.write_text("".join(f"fn filler_{i}(x: u32) -> u32 {{ x + {i}u32 }}\n" for i in range(count)) + body)
        source = digest(path)
        rows = []
        for pair in range(11):
            for label in (reversed(binaries) if pair % 2 else binaries):
                start = perf_counter_ns()
                result = subprocess.run([binaries[label], "run", path, "--no-record", "--backend", "vm"],
                                        capture_output=True, timeout=30, check=True)
                elapsed = perf_counter_ns() - start
                if result.stdout != f"{expected}\n".encode():
                    raise ValueError(f"incorrect retention by {label} on {path}: {result.stdout!r}")
                rows.append(dict(pair=pair, warmup=pair == 0, compiler=label,
                                 elapsed_ns=elapsed, stdout=result.stdout.decode()))
        if source != digest(path):
            raise ValueError("Source changed during trial")
        times = {label: median(row["elapsed_ns"] for row in rows
                               if row["compiler"] == label and not row["warmup"]) for label in binaries}
        report["trials"].append(dict(functions_added=count, source_sha256=source, rows=rows, median_ns=times))
        print(count, times)
    if hashes != {label: digest(path) for label, path in binaries.items()}:
        raise ValueError("Compiler changed during trial")
    (out / "report.json").write_text(json.dumps(report, indent=2) + "\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("before", "after", "out"):
        parser.add_argument("--" + option, type=Path, required=True)
    args = parser.parse_args()
    compare(args.before, args.after, args.out)
