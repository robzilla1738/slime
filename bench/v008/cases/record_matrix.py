"""Run and recheck the eight bounded recording comparisons on a clean revision."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import platform
import subprocess
import sys

from record_perf_audit import require, unique
from record_perf_verify import same, verify

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
SOURCES = {"w5": "apps/order_service/slime_native/src/main.slime",
           "shop": "apps/slime_shop/server/main.slime"}
FLAGS = ["--backend", "native", "--release"]
LOADS = (1, 4, 16, 32)


def read(path):
    return json.loads(path.read_bytes(), object_pairs_hook=unique)


def save(path, data):
    with path.open("x") as stream:
        json.dump(data, stream, indent=2, allow_nan=False)
        stream.write("\n")


def command(*args):
    return subprocess.check_output(args, cwd=ROOT, text=True).strip()


def digest(path):
    return sha256(path.read_bytes()).hexdigest()


def identity(compiler):
    require(not command("git", "status", "--porcelain"), "use a clean tree and an ignored output directory")
    return dict(revision=command("git", "rev-parse", "HEAD"), compiler=digest(compiler),
                platform=platform.platform(), machine=platform.machine(), python=platform.python_version(),
                clang=command("clang", "--version").splitlines()[0], flags=FLAGS,
                sources={name: digest(ROOT / path) for name, path in SOURCES.items()})


def paths(out, service):
    return {arm: out / f"{service}-{arm}" / "main" for arm in ("default", "record")}


def run(out, compiler):
    out.mkdir()
    inputs = identity(compiler)
    save(out / "inputs.json", inputs)
    # Finish all compilation before the first measurement.
    with (out / "build.log").open("xb") as log:
        for service, source in SOURCES.items():
            for arm, binary in paths(out, service).items():
                extra = ["--record-runtime"] if arm == "record" else []
                subprocess.run([compiler, "build", source, *FLAGS, *extra, "-o", binary.parent],
                               check=True, cwd=ROOT, stdout=log, stderr=subprocess.STDOUT)
    exits = {}
    for service in SOURCES:
        binaries = paths(out, service)
        args = [sys.executable, "-B", HERE / "record_perf.py", "--service", service,
                "--default", binaries["default"], "--record", binaries["record"], "--out", out / service]
        with (out / f"{service}.log").open("xb") as log:
            exits[service] = subprocess.run(args, cwd=ROOT, stdout=log, stderr=subprocess.STDOUT).returncode
    save(out / "exits.json", exits)
    same(identity(compiler), inputs, "inputs after run")


def cells(service, report, audit, status):
    require(audit["service"] == report["service"] == service and audit["verified_arms"] == 40,
            f"wrong or incomplete {service} audit")
    require(set(report["results"]) == {str(n) for n in LOADS}, f"wrong {service} ladder")
    rows = []
    for clients in LOADS:
        summary = report["results"][str(clients)]["summary"]
        speed, tail = summary["record_over_default_rps"], summary["record_over_default_p99"]
        passed = speed["low"] >= .90 and tail["high"] <= 1.0
        require(summary["within_10_percent"] is passed, "inconsistent confidence bounds")
        rows.append(dict(service=service, clients=clients, throughput=speed, p99=tail, passed=passed))
    passed = all(row["passed"] for row in rows)
    require(audit["within_budget"] is report["passed"] is passed, "inconsistent service verdict")
    require(type(status) is int and status == (0 if passed else 1), "runner exit disagrees with audit")
    return rows


def audit_matrix(out, compiler):
    inputs = read(out / "inputs.json")
    same(identity(compiler), inputs, "revision, compiler or host")
    exits = read(out / "exits.json")
    require(exits.keys() == SOURCES.keys(), "incomplete runner status")
    rows, audits = [], {}
    for service in SOURCES:
        directory = out / service
        audit = verify(directory, paths(out, service), out / f"{service}.log")
        report = read(directory / "report.json")
        for key in ("platform", "python"):
            same(report[key], inputs[key], f"{service} {key}")
        rows.extend(cells(service, report, audit, exits[service]))
        audits[service] = audit
    return dict(inputs=inputs, audits=audits, rows=rows, passed=all(r["passed"] for r in rows))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["run", "verify"])
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    out = args.directory.resolve()
    compiler = ROOT / "target/release/slime"
    if args.action == "run":
        subprocess.run(["cargo", "build", "--release", "--locked", "-p", "slime-cli"], cwd=ROOT, check=True)
        run(out, compiler)
    summary = audit_matrix(out, compiler)
    if args.action == "run":
        save(out / "matrix.json", summary)
    else:
        same(read(out / "matrix.json"), summary, "saved matrix")
    print(json.dumps(summary, allow_nan=False))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (ValueError, KeyError, TypeError, OSError, subprocess.SubprocessError) as exc:
        print(f"Invalid or incomplete matrix: {exc}", file=sys.stderr)
        sys.exit(2)
