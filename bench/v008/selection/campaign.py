"""Compare ten independent mixed edit histories against clean execution."""
import argparse
import concurrent.futures
import hashlib
import json
from pathlib import Path
import subprocess

HERE = Path(__file__).resolve().parent


def run(seed, slime, identity, directory):
    trace = directory / f"{seed}.jsonl"
    with trace.open("x") as output:
        subprocess.run(["node", HERE / "run.mjs", slime, "10000", str(seed)],
                       stdout=output, check=True)
    with trace.open() as source:
        for i in range(10001):
            row = json.loads(next(source))
            if row["i"] != i:
                raise ValueError(f"missing transition {seed}/{i}")
        stats = json.loads(next(source))
        if source.read() or stats["seed"] != seed or stats["compiler"] != identity:
            raise ValueError("mismatched seed, compiler or extra data")
        if stats["matched"] != 10001 or stats["edits"] != 10000 or stats["failures"] < 500:
            raise ValueError("insufficient edit or failure coverage")
        for key in ("restarts", "diagnostics", "reused", "executed"):
            if stats[key] <= 0:
                raise ValueError("missing coverage for " + key)
    stats["trace_sha256"] = hashlib.sha256(trace.read_bytes()).hexdigest()
    print(seed, stats["matched"], "comparisons passed", flush=True)
    return stats


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("slime", type=Path)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--jobs", type=int, default=3, choices=range(1, 11))
    args = parser.parse_args()
    args.directory.mkdir(parents=True, exist_ok=False)
    binary = args.slime.resolve()
    identity = hashlib.sha256(binary.read_bytes()).hexdigest()
    with concurrent.futures.ThreadPoolExecutor(max_workers=args.jobs) as pool:
        rows = list(pool.map(lambda seed: run(seed, binary, identity, args.directory), range(8401, 8411)))
    if hashlib.sha256(binary.read_bytes()).hexdigest() != identity:
        raise ValueError("compiler changed during the run")
    (args.directory / "report.json").write_text(json.dumps(rows, indent=2))
