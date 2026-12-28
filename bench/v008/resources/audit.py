# /// script
# requires-python = ">=3.11"
# dependencies = ["psutil==7.2.2"]
# ///
"""Recalculate artifact sizes, tree peaks and receipt ordering, then exercise failure controls."""

import argparse
import gzip
import hashlib
import itertools
import json
import subprocess
import sys
import time
from copy import deepcopy
from pathlib import Path

import ledger
import psutil


def verify_file(path, row):
    data = path.read_bytes()
    assert row["sha256"] == hashlib.sha256(data).hexdigest(), path
    assert row["bytes"] == len(data), path
    assert row["gzip9_bytes"] == len(gzip.compress(data, compresslevel=9, mtime=0)), (
        path
    )


def unique(pairs):
    obj = dict(pairs)
    if len(obj) != len(pairs):
        raise ValueError("duplicate resource evidence field")
    return obj


def check_summary(evidence):
    summary = ledger.evaluate(evidence["build"], evidence["run"])
    assert evidence["verdict"] == summary["verdict"], "verdict disagrees with measurements"
    assert json.dumps(evidence["summary"], sort_keys=True, allow_nan=False) == json.dumps(
        summary, sort_keys=True, allow_nan=False
    ), "resource summary differs from measurements"
    return summary


def verify_evidence(out):
    if not __debug__:
        raise RuntimeError("audit requires assertions")
    evidence = json.loads((out / "report.json").read_text(), object_pairs_hook=unique)
    assert evidence["profile"] == ledger.PROFILE
    build, run = evidence["build"], evidence["run"]
    summary = check_summary(evidence)
    assert evidence["compiler_sha256"] == build["compiler_build_only"]["sha256"]
    if "proof.json" in build["inputs"]:
        assert (
            hashlib.sha256((out / "proof.json").read_bytes()).hexdigest()
            == build["inputs"]["proof.json"]
        )
    built = out / "stage/target/dispatch"
    for file, key in (
        (out / "slime", "compiler_build_only"),
        (out / "dispatch", "stripped"),
        (built / "index.html", "browser"),
        (built / "dispatch", "unstripped"),
        (out / "symbols.txt", "symbol_inventory"),
    ):
        verify_file(file, build[key])
    for name, row in build["generated_build_only"].items():
        verify_file(built / name, row)
    assert ledger.dependencies(out / "dispatch") == build["native_dependencies"]
    if build.get("static_pie") is not None:
        assert not build["native_dependencies"]
        assert ledger.static_pie_evidence(out / "dispatch") == build["static_pie"]
        ledger.static_pie_evidence(built / "dispatch")
    assert ledger.attribution(out / "dispatch") == build["stripped_sections"]
    cursor = 0
    for part in build["stripped_sections"]:
        assert part["offset"] == cursor
        cursor += part["bytes"]
    assert cursor == build["installed_native_bytes"] == build["stripped"]["bytes"]
    symbols = ledger.command("nm", built / "dispatch")
    assert symbols == (out / "symbols.txt").read_text().strip()
    assert not ledger.forbidden_symbols(symbols)
    archive = out / "stage" / ledger.SQLITE
    assert archive.exists() == (ledger.SQLITE in build["inputs"])
    if archive.exists():
        assert ledger.digest(archive) == build["inputs"][ledger.SQLITE]
        ledger.check_sqlite(symbols, build["native_dependencies"])
    for phase in ("idle", "active"):
        rows = run[phase]
        assert len(rows) == summary[phase]["observations"]
        assert (
            max(sum(m["rss"] for m in row["members"]) for row in rows)
            == summary[phase]["tree_rss_peak_bytes"]
        )
    verify_file(out / "points.json", run["data"])
    points = json.loads((out / "points.json").read_bytes())["points"]
    assert len(points) == ledger.PROFILE["points"]
    assert all(a["id"] < b["id"] for a, b in itertools.pairwise(points))
    expected = [(10, 10), (10, 10), (0, 0), (32767, 32767), (837, 2049)]
    for key, ((x, y), row) in enumerate(zip(expected, run["results"], strict=True), 1):
        ordered = min(
            ((p["x"] - x) ** 2 + (p["y"] - y) ** 2, p["id"], p)
            for p in points
            if p["capacity"]
        )
        _, pid, winner = ordered
        assert row["request"] == {
            "id": key,
            "point": pid,
            "x": x,
            "y": y,
            "radius": 65535,
            "version": 0,
        }
        assert row["receipt"] == {"id": key, "point": pid, "version": 1}
        winner["capacity"] -= 1
    return build, run, summary


def audit(out):
    build, run, summary = verify_evidence(out)
    assert summary["verdict"] == "PASS", summary["failures"]
    return build, run


def controls(build, run):
    for label, edit in [
        ("missing rss", lambda b, r: r["active"][0]["members"][0].pop("rss")),
        (
            "nonfinite CPU",
            lambda b, r: r["idle"][0]["members"][0].update(cpu_s=float("nan")),
        ),
        ("absent startup", lambda b, r: r.update(startup_ms=None)),
        ("no samples", lambda b, r: r.update(active=[])),
        ("missing request", lambda b, r: r["results"].pop()),
        ("missing inventory", lambda b, r: b.pop("native_dependencies")),
        ("missing dependencies", lambda b, r: b.update(native_dependencies=[], static_pie=None)),
        ("wrong static binary", lambda b, r: b.update(native_dependencies=[],
            static_pie={"format": "linux-static-pie-v1", "sha256": "0" * 64})),
        ("missing symbols", lambda b, r: b["symbol_inventory"].update(bytes=0)),
    ]:
        b, r = deepcopy((build, run))
        edit(b, r)
        try:
            ledger.evaluate(b, r)
        except (ValueError, KeyError):
            continue
        raise AssertionError("accepted " + label)
    for edit in [
        lambda b, r: b["native_dependencies"].append("/opt/extra.so"),
        lambda b, r: b.update(
            unexpected_symbols=ledger.forbidden_symbols("0000 T _slime_tls_client")
        ),
        lambda b, r: b.update(
            unexpected_symbols=ledger.forbidden_symbols("0000 T slime_runtime_record_alloc")
        ),
        lambda b, r: b["browser"].update(gzip9_bytes=1048577),
        lambda b, r: r["idle"][-1]["members"][0].update(cpu_s=100),
    ]:
        b, r = deepcopy((build, run))
        edit(b, r)
        assert ledger.evaluate(b, r)["verdict"] == "FAIL"
    # Anti-correlated process peaks must be summed per observation, never per PID.
    rows = [
        {
            "t": i / 10,
            "members": [
                {"pid": pid, "rss": rss, "cpu_s": i / 100, "pss": rss}
                for pid, rss in enumerate(pair, 1)
            ],
        }
        for i, pair in enumerate([(9, 1), (1, 9), (2, 3)])
    ]
    assert ledger.summarize(rows, 1)["tree_rss_peak_bytes"] == 10
    # A real child with a grandchild must be included. Its parent (this audit) must not.
    script = "import subprocess; p=subprocess.Popen(['sleep','1']); print(p.pid,flush=True); p.wait()"
    with subprocess.Popen(
        [sys.executable, "-c", script], stdout=subprocess.PIPE
    ) as proc:
        child = int(proc.stdout.readline())
        snap = ledger.sample(psutil.Process(proc.pid), time.monotonic())
        assert {m["pid"] for m in snap["members"]} == {proc.pid, child}


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("audit requires assertions")
    parser = argparse.ArgumentParser()
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    try:
        build, run, summary = verify_evidence(args.output)
    except (AssertionError, ValueError, KeyError, TypeError, OSError, subprocess.SubprocessError) as exc:
        print(f"Invalid resource evidence: {exc}", file=sys.stderr)
        sys.exit(2)
    if summary["verdict"] != "PASS":
        print(json.dumps(summary, allow_nan=False))
        sys.exit(1)
    controls(build, run)
    print(
        "PASS artifact ledger, 100003 points, exact receipts, process-tree scope and failure controls"
    )
