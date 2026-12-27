"""Check raw Dispatch measurements against the pinned profile and independent oracle."""
import argparse
import base64
import hashlib
import json
import math
from pathlib import Path
import subprocess
import sys
import tempfile
import tomllib

from dispatch_resources import audit, same

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from oracle.dispatch import winner, uint

MANIFEST = Path(__file__).resolve().parents[1] / "manifest.toml"
DRIVER = MANIFEST.parents[2] / "apps/dispatch/compute"


def unique(items):
    result = {}
    for key, value in items:
        if key in result:
            raise ValueError(f"duplicate field {key}")
        result[key] = value
    return result


def digest(data):
    return hashlib.sha256(data).hexdigest()


def validate_workload(points, samples):
    """Independently reconstruct the frozen point cloud and query sequence."""
    for i, point in enumerate(points):
        expected = dict(id=i, x=i * 129 % 32768, y=i * 31 % 32768,
                        capacity=i % 5, closed=i % 11 == 0, version=1)
        if point != expected or type(point["version"]) is not int:
            raise ValueError(f"wrong input point {i}")
    for i, row in enumerate(samples):
        slot = i % 16
        if row["query"] != dict(x=113 + 1877 * slot, y=101 + 167 * slot,
                                radius=1536 if slot else 0):
            raise ValueError(f"wrong query at sample {i}")


def evaluate(config, evidence, points):
    if set(config) != {"profile", "backend", "input_points", "observations", "limits"}:
        raise ValueError("invalid workload")
    limits = config["limits"]
    if not limits or limits.keys() - {"steady_p99_ms", "result_readback_bytes", "upload_bytes"}:
        raise ValueError("unknown or empty budget")
    for limit in limits.values():
        if type(limit) not in (float, int) or not math.isfinite(limit) or limit < 0:
            raise ValueError("invalid budget")
    if evidence["profile"] != config["profile"] or len(points) != config["input_points"]:
        raise ValueError("profile or input size mismatch")
    samples = evidence["samples"]
    if type(samples) is not list or len(samples) != uint(config["observations"]) or not samples:
        raise ValueError("incomplete measurement series")
    missing, failures, durations = set(), [], []
    metrics = {}
    by_id = {p["id"]: p for p in points}
    expected = {}
    for i, row in enumerate(samples):
        if uint(row["sequence"]) != i:
            raise ValueError("reordered or duplicate observation")
        if row["backend"] != config["backend"]:
            failures.append(f"sample {i} ran on {row['backend']}")
        q = row["query"]
        key = tuple(uint(q[k], 65535 if k == "radius" else 32767) for k in ("x", "y", "radius"))
        if key not in expected:
            expected[key] = winner(points, q)
        actual = row["id"]
        if actual is not None:
            uint(actual)
        if actual != expected[key]:
            failures.append(f"sample {i} expected {expected[key]}, got {actual}")
        else:
            distance = None
            if actual is not None:
                point = by_id[actual]
                distance = (point["x"] - key[0])**2 + (point["y"] - key[1])**2
            if "distance_squared" not in row:
                missing.add("distance_squared")
            elif (row["distance_squared"] != distance or
                  (distance is not None and type(row["distance_squared"]) is not int)):
                failures.append(f"sample {i} incorrect squared distance")
        for name in limits:
            field = "elapsed_ms" if name == "steady_p99_ms" else name
            value = row.get(field)
            if value is None:
                missing.add(field)
            elif field == "elapsed_ms":
                if type(value) not in (int, float) or not math.isfinite(value) or value <= 0:
                    raise ValueError("invalid duration")
                durations.append(value)
            else:
                metrics[name] = max(metrics.get(name, 0), uint(value, 2**53-1))
    if len(durations) == len(samples):
        metrics["steady_p99_ms"] = sorted(durations)[math.ceil(.99 * len(samples))-1]
    for name, observed in metrics.items():
        if observed > limits[name]:
            failures.append(f"{name} {observed} exceeds {limits[name]}")
    report = dict(samples=len(samples), metrics=metrics, missing=sorted(missing), failures=failures)
    audit(config, evidence, points, report)
    return report


def check_bundle(compiler, artifact):
    """Reconstruct the standalone module from a fresh build using the receipt compiler."""
    with tempfile.TemporaryDirectory() as out:
        subprocess.run([compiler.resolve(strict=True), "build", "packages/dispatch_score",
                        "--release", "--lib", "--target", "web", "--emit-compute", "--out", out],
                       cwd=MANIFEST.parents[2], stdout=subprocess.DEVNULL, check=True)
        directory = Path(out)
        glue = (directory / "dispatch_score.compute.mjs").read_text()
        shader = json.dumps((directory / "dispatch_score.wgsl").read_text(), ensure_ascii=False)
        wasm = base64.b64encode((directory / "dispatch_score.wasm").read_bytes()).decode("ascii")
    kernel = (glue + "\nexport const wgsl=" + shader + ";\nexport const wasm=Uint8Array.from(atob('"
              + wasm + "'),c=>c.charCodeAt(0));\n")
    driver = (DRIVER / "index.mjs").read_text()
    dependency = 'import { loadCompute, wasm, wgsl } from "./generated/kernel.mjs";'
    if driver.count(dependency) != 1 or driver.replace(dependency, kernel).encode() != artifact:
        raise ValueError("Dispatch bundle differs from fresh compiler output")


def check_raw(samples_path, evidence, pins):
    raw = json.loads(samples_path.read_bytes(), object_pairs_hook=unique)
    expected = {k: v for k, v in evidence.items() if k not in pins and k not in ("timestamp", "host", "profile")}
    if not same(raw, expected):
        raise ValueError("Dispatch raw measurements differ from evidence")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("workload")
    for name in ("points", "artifact", "evidence"):
        parser.add_argument(name, type=Path)
    parser.add_argument("--revision", required=True)
    parser.add_argument("--compiler", type=Path, help="rebuild the measured module and check raw samples")
    args = parser.parse_args()
    try:
        manifest = MANIFEST.read_bytes()
        policy = tomllib.loads(manifest.decode())
        if policy["version"] != 1:
            raise ValueError("unsupported budget version")
        raw = args.evidence.read_bytes()
        data = json.loads(raw, object_pairs_hook=unique)
        points = args.points.read_bytes()
        artifact = args.artifact.read_bytes()
        pins = dict(revision=args.revision, workload=args.workload,
                    manifest_sha256=digest(manifest), input_sha256=digest(points),
                    artifact_sha256=digest(artifact),
                    driver_sha256=digest((DRIVER / "measure.mjs").read_bytes()),
                    tracer_sha256=digest((DRIVER / "resource-checks.mjs").read_bytes()))
        for k, v in pins.items():
            if data[k] != v:
                raise ValueError(f"stale or mismatched {k}")
        if args.compiler:
            check_raw(args.evidence.with_name("samples.json"), data, pins)
            check_bundle(args.compiler, artifact)
            pins["compiler_sha256"] = digest(args.compiler.read_bytes())
        rows = json.loads(points, object_pairs_hook=unique)
        validate_workload(rows, data["samples"])
        report = evaluate(policy["workloads"][args.workload], data, rows)
        report.update(**pins, evidence_sha256=digest(raw))
    except (ValueError, TypeError, KeyError, OSError, OverflowError, subprocess.CalledProcessError) as exc:
        report = dict(verdict="error", detail=str(exc))
    print(json.dumps(report, indent=2, allow_nan=False))
    return {"pass": 0, "fail": 1, "error": 2, "inconclusive": 4}[report["verdict"]]


if __name__ == "__main__":
    sys.exit(main())
