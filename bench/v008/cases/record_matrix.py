"""Run and recheck the eight bounded recording comparisons on a clean revision."""
import argparse
import json
from pathlib import Path
import platform
import subprocess
import sys

from record_perf import SOURCES
from record_perf_audit import require
from record_perf_controls import calibrate, cpu_identity, run_pilots
from record_perf_verify import digest, read, same, save, verify

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
FLAGS = ["--backend", "native", "--release"]
LOADS = (1, 4, 16, 32)


def command(*args):
    return subprocess.check_output(args, cwd=ROOT, text=True).strip()


def identity(compiler):
    require(not command("git", "status", "--porcelain"), "use a clean tree and an ignored output directory")
    return dict(revision=command("git", "rev-parse", "HEAD"), compiler=digest(compiler),
                platform=platform.platform(), machine=platform.machine(), python=platform.python_version(),
                cpu=cpu_identity(),
                clang=command("clang", "--version").splitlines()[0], flags=FLAGS,
                sources={name: digest(ROOT / path) for name, path in SOURCES.items()})


def paths(out, service):
    return {arm: out / f"{service}-{arm}" / "main" for arm in ("default", "record")}


def measure_service(args, service, log):
    # Keep the complete diagnostic locally. Only the runner's bounded worker
    # message belongs in a public job log, never an arbitrary traceback.
    result = subprocess.run(args, cwd=ROOT, stdout=log, stderr=subprocess.PIPE)
    log.write(result.stderr)
    if result.returncode == 2 and result.stderr.startswith(f"service={service} arm=".encode()):
        print(result.stderr.splitlines()[0][:256].decode("ascii", "replace"), file=sys.stderr)
    return result.returncode


def run(out, compiler, client="c"):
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
                "--client", client,
                "--default", binaries["default"], "--record", binaries["record"], "--out", out / service]
        with (out / f"{service}.log").open("xb") as log:
            exits[service] = measure_service(args, service, log)
    save(out / "exits.json", exits)
    same(identity(compiler), inputs, "inputs after run")


def cells(service, report, audit, status):
    pairs = report.get("pairs", 5)
    require(audit["service"] == report["service"] == service and audit["verified_arms"] == 8 * pairs,
            f"wrong or incomplete {service} audit")
    require(set(report["results"]) == {str(n) for n in LOADS}, f"wrong {service} ladder")
    rows = []
    for clients in LOADS:
        summary = report["results"][str(clients)]["summary"]
        speed, tail = summary["record_over_default_rps"], summary["record_over_default_p99"]
        passed = speed["low"] >= .90 and tail["high"] <= 1.0
        proposed = speed["low"] >= .90 and tail["high"] <= 1.10
        require(summary["within_10_percent"] is passed, "inconsistent confidence bounds")
        require(summary["within_10_percent_p99_110"] is proposed, "inconsistent 1.10 bounds")
        row = dict(service=service, clients=clients, throughput=speed, p99=tail, passed=passed,
                   p99_100=passed, p99_110=proposed)
        if "method" in summary:
            row["method"] = summary["method"]
            row["hodges_lehmann"] = summary["hodges_lehmann"]
            row["paired_t"] = summary["paired_t"]
            row["legacy_n5"] = summary["legacy_n5"]
        rows.append(row)
    passed = all(row["passed"] for row in rows)
    require(audit["within_budget"] is report["passed"] is passed, "inconsistent service verdict")
    require(audit["p99_110"] is all(row["p99_110"] for row in rows), "inconsistent 1.10 verdict")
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
    strict = all(r["p99_100"] for r in rows)
    return dict(inputs=inputs, audits=audits, rows=rows, p99_limit=1.00, passed=strict,
                p99_100=strict, p99_110=all(r["p99_110"] for r in rows))


def calibrated(matrix, controls):
    score = controls["p99_110"]
    cinputs = controls["inputs"]
    minputs = matrix.get("inputs", {})
    if "cpu" in cinputs or "cpu" in minputs:
        require(isinstance(cinputs.get("cpu"), dict) and isinstance(minputs.get("cpu"), dict),
                "missing calibration cpu identity")
        same(cinputs["cpu"], minputs["cpu"], "calibration cpu")
    pairs = cinputs.get("pairs", 5)
    expected_arms = 8 + 20 * 2 * 8 * 2 * pairs
    require(controls["verified_arms"] == expected_arms, "incomplete control evidence")
    defaults = {s: matrix["audits"][s]["binary_sha256"]["default"] for s in SOURCES}
    same(cinputs["binary_sha256"], defaults, "calibration binaries")
    cclient = cinputs.get("client", "python")
    for s in SOURCES:
        audit = matrix["audits"][s]
        if "pairs" in audit:
            same(pairs, audit["pairs"], f"{s} calibration pairs")
        if "warmup" in audit and "measured" in audit and "loads" in cinputs:
            same(cinputs["loads"][s], dict(warmup=audit["warmup"], measured=audit["measured"]),
                 f"{s} calibration loads")
        if "loads" in audit and "loads_by_clients" in cinputs:
            same(cinputs["loads_by_clients"][s], audit["loads"], f"{s} calibration per-concurrency loads")
        if "client" in audit:
            same(cclient, audit["client"], f"{s} calibration client")
    accepted = 19 <= score["null_passes"] <= 20 and score["slowdown_failures"] == 20
    require(score["passed"] is accepted, "inconsistent calibration verdict")
    key = "p99_110" if accepted else "p99_100"
    rows = [dict(row, passed=row[key]) for row in matrix["rows"]]
    return dict(matrix, controls=controls, rows=rows, p99_limit=1.10 if accepted else 1.00,
                passed=accepted and all(row["passed"] for row in rows))


def format_summary(report, title="Recording qualification summary"):
    """Build a prominent Markdown report and GitHub Actions annotations for a matrix/calibrated report."""
    rows = report["rows"]
    limit = report.get("p99_limit", 1.00)
    passed = report.get("passed", False)
    status = "PASS" if passed else "FAIL"
    cpu = report.get("inputs", {}).get("cpu", {})
    cpu_label = f"{cpu.get('model_name', 'unknown')} ({cpu.get('logical_cpus', '?')} logical CPUs)" if cpu else "unknown"
    ctrl = report.get("controls", {}).get("p99_110")
    lines = [
        f"### {title}: **{status}**",
        "",
        f"- CPU: `{cpu_label}`",
        f"- Active p99 gate: `<={limit:.2f}` (0% goal: `<=1.00`, release gate when controls pass: `<=1.10`; throughput goal: `>=0.90`)",
    ]
    if ctrl is not None:
        cstatus = "PASS" if ctrl["passed"] else "FAIL"
        lines.append(f"- Control rounds: **{cstatus}** (null passes `{ctrl['null_passes']}/20`, delay catches `{ctrl['slowdown_failures']}/20`)")
    else:
        lines.append("- Control rounds: **pending calibration** (showing raw 0% goal and <=10% gate)")

    annotations = []
    misses = []
    if ctrl is not None and not ctrl["passed"]:
        msg = f"Control rounds failed: null_passes={ctrl['null_passes']}/20 slowdown_failures={ctrl['slowdown_failures']}/20"
        misses.append(f"- **ERROR:** {msg}")
        annotations.append(f"::error::{msg}")
    for row in rows:
        label = f"{row['service']} c={row['clients']}"
        rps_low = row["throughput"]["low"]
        p99_high = row["p99"]["high"]
        if rps_low < 0.90:
            msg = f"{label} missed throughput >=0.90 (low={rps_low:.4f})"
            misses.append(f"- **MISS (throughput):** {msg}")
            annotations.append(f"::error::{msg}")
        if p99_high > 1.10:
            msg = f"{label} missed <=10% gate on p99 (high={p99_high:.4f} > 1.10)"
            misses.append(f"- **MISS (p99 <=10% gate):** {msg}")
            annotations.append(f"::error::{msg}")
        elif p99_high > 1.00:
            level = "warning" if limit >= 1.10 and rps_low >= 0.90 else "error"
            msg = f"{label} missed 0% goal on p99 (high={p99_high:.4f}; within <=10% gate)"
            misses.append(f"- **MISS (p99 0% goal):** {msg}")
            annotations.append(f"::{level}::{msg}")

    if misses:
        lines.extend(["", "#### Misses", *misses])
    else:
        lines.extend(["", "All 8 cells met throughput >=0.90 and p99 0% goal <=1.00."])

    lines.extend([
        "",
        "| Service | Clients | Throughput [low, high] | p99 [low, high] | 0% goal | <=10% gate |",
        "|---|---:|---|---|---|---|",
    ])
    for row in rows:
        spd, tail = row["throughput"], row["p99"]
        g0 = "PASS" if row["p99_100"] else "MISS"
        g10 = "PASS" if row["p99_110"] else "MISS"
        lines.append(
            f"| {row['service']} | {row['clients']} | [{spd['low']:.4f}, {spd['high']:.4f}] "
            f"| [{tail['low']:.4f}, {tail['high']:.4f}] | {g0} | {g10} |"
        )
    return "\n".join(lines) + "\n", annotations


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["run", "verify", "calibrate", "pilots", "finalize", "summary"])
    parser.add_argument("target", type=Path)
    parser.add_argument("--client", choices=("c", "python"), default="c")
    parser.add_argument("--calibrate", action="store_true", help="also run all controls on the new matrix")
    parser.add_argument("--annotations", action="store_true", help="emit GitHub Actions warning/error annotations")
    args = parser.parse_args()
    if args.calibrate and args.action != "run":
        parser.error("--calibrate is for a new run. Use the calibrate action for a saved matrix.")
    if args.action == "summary":
        report = read(args.target.resolve())
        text, annotations = format_summary(report)
        sys.stdout.write(text)
        if args.annotations:
            for note in annotations:
                print(note, file=sys.stderr)
        return 0
    out = args.target.resolve()
    compiler = ROOT / "target/release/slime"
    if args.action == "pilots":
        binaries = {s: paths(out, s)["default"] for s in SOURCES}
        delays = run_pilots(out / "controls-pilots", binaries, client=args.client)
        print(json.dumps(dict(delays_ns=delays), allow_nan=False))
        return 0
    if args.action == "finalize":
        matrix = read(out / "matrix.json")
        require(matrix["inputs"]["revision"] == command("git", "rev-parse", "HEAD"), "matrix revision mismatch")
        require(matrix["inputs"]["compiler"] == digest(compiler), "matrix compiler mismatch")
        saved_controls = read(out / "controls/controls.json")
        controls = {k: v for k, v in saved_controls.items() if k != "cells"}
        summary = calibrated(matrix, controls)
        save(out / "calibrated.json", summary)
        print(json.dumps(summary, allow_nan=False))
        return 0 if summary["passed"] else 1
    if args.action == "run":
        subprocess.run(["cargo", "build", "--release", "--locked", "-p", "slime-cli"], cwd=ROOT, check=True)
        run(out, compiler, client=args.client)
    summary = audit_matrix(out, compiler)
    if args.action == "run":
        save(out / "matrix.json", summary)
    else:
        same(read(out / "matrix.json"), summary, "saved matrix")
    measure = args.calibrate or args.action == "calibrate"
    saved = out / "calibrated.json"
    if measure or (out / "controls").exists() or saved.exists():
        binaries = {s: paths(out, s)["default"] for s in SOURCES}
        controls = calibrate(out / "controls", binaries, measure, client=args.client)
        same(identity(compiler), summary["inputs"], "inputs after calibration")
        summary = calibrated(summary, controls)
        if measure:
            save(saved, summary)
        else:
            same(read(saved), summary, "saved calibrated matrix")
    print(json.dumps(summary, allow_nan=False))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (ValueError, KeyError, TypeError, OSError, subprocess.SubprocessError) as exc:
        print(f"Invalid or incomplete matrix: {exc}", file=sys.stderr)
        sys.exit(2)
