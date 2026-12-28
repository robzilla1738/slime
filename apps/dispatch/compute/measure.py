"""Generate raw Dispatch measurements, then verify using the independent v008 runner."""

import argparse
import hashlib
import json
import platform
import subprocess
import sys
import tomllib
from datetime import UTC, datetime
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
BENCH = ROOT / "bench/v008"


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("workload")
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    manifest = BENCH / "manifest.toml"
    config = tomllib.loads(manifest.read_text())["workloads"][args.workload]
    profile = config["profile"]
    if profile == "apple-m5-max":
        display = subprocess.check_output(
            ["/usr/sbin/system_profiler", "SPDisplaysDataType"], text=True
        )
        if "Chipset Model: Apple M5 Max" not in display:
            raise SystemExit("Requires Apple M5 Max")
    elif profile != "cpu-local":
        raise SystemExit("This host has no identity check for that profile")
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    points = out / "points.json"
    rows = [
        {
            "id": i,
            "x": (129 * i) % 32768,
            "y": (31 * i) % 32768,
            "capacity": i % 5,
            "closed": i % 11 == 0,
            "version": 1,
        }
        for i in range(config["input_points"])
    ]
    points.write_text(json.dumps(rows, separators=(",", ":")))
    artifact = out / "dispatch.mjs"
    driver = (HERE / "index.mjs").read_text()
    dependency = 'import { loadCompute, wasm, wgsl } from "./generated/kernel.mjs";'
    if driver.count(dependency) != 1:
        raise SystemExit("Driver imports changed, check the standalone bundle")
    artifact.write_text(
        driver.replace(dependency, (HERE / "generated/kernel.mjs").read_text())
    )
    revision = subprocess.check_output(
        ["git", "rev-parse", "HEAD"], cwd=ROOT, text=True
    ).strip()
    pins = {
        "revision": revision,
        "profile": profile,
        "workload": args.workload,
        "manifest_sha256": digest(manifest),
        "input_sha256": digest(points),
        "artifact_sha256": digest(artifact),
        "driver_sha256": digest(HERE / "measure.mjs"),
        "tracer_sha256": digest(HERE / "resource-checks.mjs"),
        "host": platform.platform(),
        "timestamp": datetime.now(UTC).isoformat(),
    }
    subprocess.run(
        ["node", str(HERE / "measure.mjs"), str(out), json.dumps(config)], check=True
    )
    raw = json.loads((out / "samples.json").read_text())
    if profile == "apple-m5-max" and raw["vendor"] != "apple":
        raise SystemExit("Unexpected WebGPU vendor")
    evidence = out / "evidence.json"
    evidence.write_text(json.dumps({**raw, **pins}, indent=2))
    return subprocess.call(
        [
            sys.executable,
            "-B",
            str(BENCH / "verify/report.py"),
            args.workload,
            str(points),
            str(artifact),
            str(evidence),
            "--revision",
            revision,
        ]
    )


if __name__ == "__main__":
    sys.exit(main())
