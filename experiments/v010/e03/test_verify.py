#!/usr/bin/env python3
"""Tamper tests for the E03 verifier.

Each case copies the committed raw results, applies one adversarial change,
and requires verify.main() to reject it. The unmodified results must pass.
"""
from __future__ import annotations

import contextlib
import io
import json
import shutil
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import verify  # noqa: E402


def load(path: Path) -> dict:
    return json.loads(path.read_text())


def save(path: Path, value: dict) -> None:
    path.write_text(json.dumps(value, indent=2, sort_keys=True) + "\n")


def run_verify(results: Path) -> int:
    old = verify.RESULTS
    verify.RESULTS = results
    try:
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            return verify.main()
    finally:
        verify.RESULTS = old


def mutate_pop_cell_4(root: Path) -> None:
    path = root / "runs.json"
    data = load(path)
    data["cells"] = [c for c in data["cells"] if c["clients"] != 4]
    save(path, data)


def mutate_pop_cell_1(root: Path) -> None:
    path = root / "runs.json"
    data = load(path)
    data["cells"] = [c for c in data["cells"] if c["clients"] != 1]
    save(path, data)


def mutate_per_event_raw_ones(root: Path) -> None:
    path = root / "per_event.json"
    data = load(path)
    entry = data["results"]["event32_batched"]
    entry["raw_ns"] = [1] * len(entry["raw_ns"])
    save(path, data)


def mutate_per_event_median(root: Path) -> None:
    path = root / "per_event.json"
    data = load(path)
    data["results"]["event32_batched"]["median_ns_per_op"] *= 1.5
    save(path, data)


def mutate_per_event_mean(root: Path) -> None:
    path = root / "per_event.json"
    data = load(path)
    data["results"]["event32_batched"]["mean_ns_per_op"] *= 1.5
    save(path, data)


def mutate_per_event_p10(root: Path) -> None:
    path = root / "per_event.json"
    data = load(path)
    data["results"]["event32_batched"]["p10_ns_per_op"] *= 1.5
    save(path, data)


def mutate_per_event_p90(root: Path) -> None:
    path = root / "per_event.json"
    data = load(path)
    data["results"]["event32_batched"]["p90_ns_per_op"] *= 1.5
    save(path, data)


def mutate_per_event_ops(root: Path) -> None:
    path = root / "per_event.json"
    data = load(path)
    data["results"]["event32_batched"]["ops"] += 1
    save(path, data)


def mutate_per_event_trials(root: Path) -> None:
    path = root / "per_event.json"
    data = load(path)
    data["results"]["event32_batched"]["trials"] += 1
    save(path, data)


def mutate_per_event_build_commit(root: Path) -> None:
    path = root / "per_event.json"
    data = load(path)
    data["build"]["commit"] = "0" * 40
    save(path, data)


def mutate_runs_samples_ones(root: Path) -> None:
    path = root / "runs.json"
    data = load(path)
    arm = data["cells"][0]["pairs"][0]["arms"]["default"]
    arm["samples_ns"] = [1] * len(arm["samples_ns"])
    save(path, data)


def mutate_runs_mean(root: Path) -> None:
    path = root / "runs.json"
    data = load(path)
    data["cells"][0]["pairs"][0]["arms"]["default"]["mean_ns"] *= 1.5
    save(path, data)


def mutate_runs_median(root: Path) -> None:
    path = root / "runs.json"
    data = load(path)
    data["cells"][0]["pairs"][0]["arms"]["default"]["median_ns"] *= 1.5
    save(path, data)


def mutate_runs_p99(root: Path) -> None:
    path = root / "runs.json"
    data = load(path)
    data["cells"][0]["pairs"][0]["arms"]["default"]["p99_ns"] *= 1.5
    save(path, data)


def mutate_runs_elapsed(root: Path) -> None:
    path = root / "runs.json"
    data = load(path)
    data["cells"][0]["pairs"][0]["arms"]["default"]["elapsed_ns"] *= 1.5
    save(path, data)


def mutate_runs_default_sha(root: Path) -> None:
    path = root / "runs.json"
    data = load(path)
    data["build"]["default_sha256"] = "0" * 64
    save(path, data)


def mutate_runs_proto_sha(root: Path) -> None:
    path = root / "runs.json"
    data = load(path)
    data["build"]["prototype_sha256"] = "0" * 64
    save(path, data)


def mutate_runs_compiler_sha(root: Path) -> None:
    path = root / "runs.json"
    data = load(path)
    data["build"]["compiler_sha256"] = "0" * 64
    save(path, data)


def mutate_runs_commit(root: Path) -> None:
    path = root / "runs.json"
    data = load(path)
    data["build"]["commit"] = "0" * 40
    save(path, data)


def mutate_runs_cells_list(root: Path) -> None:
    path = root / "runs.json"
    data = load(path)
    data["build"]["cells"] = [1]
    save(path, data)


def mutate_runs_mode(root: Path) -> None:
    path = root / "runs.json"
    data = load(path)
    data["build"]["mode"] = "bogus"
    save(path, data)


def mutate_runs_duplicate_cell(root: Path) -> None:
    path = root / "runs.json"
    data = load(path)
    data["cells"].append(json.loads(json.dumps(data["cells"][0])))
    save(path, data)


def mutate_runs_proto_events_zero(root: Path) -> None:
    path = root / "runs.json"
    data = load(path)
    data["cells"][0]["pairs"][0]["arms"]["prototype"]["prototype_events"] = 0
    save(path, data)


def mutate_runs_cpu_negative(root: Path) -> None:
    path = root / "runs.json"
    data = load(path)
    data["cells"][0]["pairs"][0]["arms"]["default"]["service_cpu_ns"] = -1
    save(path, data)


def mutate_event_stats_proto_sha(root: Path) -> None:
    path = root / "event_stats.json"
    data = load(path)
    data["build"]["prototype_sha256"] = "0" * 64
    save(path, data)


def mutate_event_stats_commit(root: Path) -> None:
    path = root / "event_stats.json"
    data = load(path)
    data["build"]["commit"] = "0" * 40
    save(path, data)


def mutate_event_stats_events_per_order(root: Path) -> None:
    path = root / "event_stats.json"
    data = load(path)
    data["prototype"]["events_per_order"] *= 1.5
    save(path, data)


def mutate_event_stats_payload_per_order(root: Path) -> None:
    path = root / "event_stats.json"
    data = load(path)
    data["prototype"]["payload_bytes_per_order"] *= 1.5
    save(path, data)


def mutate_event_stats_capture_per_order(root: Path) -> None:
    path = root / "event_stats.json"
    data = load(path)
    data["capture"]["events_per_order"] *= 1.5
    save(path, data)


def mutate_replay_build_commit(root: Path) -> None:
    path = root / "replay.json"
    data = load(path)
    data["build"]["commit"] = "0" * 40
    save(path, data)


def mutate_replay_build_proto_sha(root: Path) -> None:
    path = root / "replay.json"
    data = load(path)
    data["build"]["prototype_sha256"] = "0" * 64
    save(path, data)


def mutate_replay_median(root: Path) -> None:
    path = root / "replay.json"
    data = load(path)
    data["events_median_ns_per_pass"] *= 1.5
    save(path, data)


def mutate_replay_model_error(root: Path) -> None:
    path = root / "replay.json"
    data = load(path)
    data["events_ns_per_pass"] = [x * 1.25 for x in data["events_ns_per_pass"]]
    control = verify.median(data["control_ns_per_pass"])
    events = verify.median(data["events_ns_per_pass"])
    data["events_median_ns_per_pass"] = events
    data["events_added_ns_per_request"] = (events - control) / data["requests_covered"]
    save(path, data)
    decision_path = root / "decision.json"
    decision = load(decision_path)
    decision["measured_ns_per_request"] = data["events_added_ns_per_request"]
    decision["relative_error"] = abs(
        decision["model_ns_per_request"] - decision["measured_ns_per_request"]
    ) / decision["measured_ns_per_request"]
    save(decision_path, decision)


def mutate_repeated_order(root: Path) -> None:
    path = root / "runs.json"
    data = load(path)
    pairs = data["cells"][0]["pairs"]
    pairs[1]["order"] = list(pairs[0]["order"])
    save(path, data)


def mutate_invalid_order(root: Path) -> None:
    path = root / "runs.json"
    data = load(path)
    data["cells"][0]["pairs"][0]["order"] = ["default", "default"]
    save(path, data)


def mutate_decision_extra_retention(root: Path) -> None:
    path = root / "decision.json"
    data = load(path)
    data["retained_throughput"]["99"] = 1.0
    save(path, data)


def mutate_decision_missing_retention(root: Path) -> None:
    path = root / "decision.json"
    data = load(path)
    del data["retained_throughput"]["4"]
    save(path, data)


def mutate_decision_build_commit(root: Path) -> None:
    path = root / "decision.json"
    data = load(path)
    data["build_commit"] = "0" * 40
    save(path, data)


def mutate_decision_default_sha(root: Path) -> None:
    path = root / "decision.json"
    data = load(path)
    data["default_sha256"] = "0" * 64
    save(path, data)


def mutate_decision_proto_sha(root: Path) -> None:
    path = root / "decision.json"
    data = load(path)
    data["prototype_sha256"] = "0" * 64
    save(path, data)


def mutate_decision_missing_fallback(root: Path) -> None:
    path = root / "decision.json"
    data = load(path)
    data["fallback"] = ""
    save(path, data)


CASES = [
    ("pop_cell_4", mutate_pop_cell_4),
    ("pop_cell_1", mutate_pop_cell_1),
    ("per_event_raw_ones", mutate_per_event_raw_ones),
    ("per_event_median", mutate_per_event_median),
    ("per_event_mean", mutate_per_event_mean),
    ("per_event_p10", mutate_per_event_p10),
    ("per_event_p90", mutate_per_event_p90),
    ("per_event_ops", mutate_per_event_ops),
    ("per_event_trials", mutate_per_event_trials),
    ("per_event_build_commit", mutate_per_event_build_commit),
    ("runs_samples_ones", mutate_runs_samples_ones),
    ("runs_mean", mutate_runs_mean),
    ("runs_median", mutate_runs_median),
    ("runs_p99", mutate_runs_p99),
    ("runs_elapsed", mutate_runs_elapsed),
    ("runs_default_sha", mutate_runs_default_sha),
    ("runs_proto_sha", mutate_runs_proto_sha),
    ("runs_compiler_sha", mutate_runs_compiler_sha),
    ("runs_commit", mutate_runs_commit),
    ("runs_cells_list", mutate_runs_cells_list),
    ("runs_mode", mutate_runs_mode),
    ("runs_duplicate_cell", mutate_runs_duplicate_cell),
    ("runs_proto_events_zero", mutate_runs_proto_events_zero),
    ("runs_cpu_negative", mutate_runs_cpu_negative),
    ("event_stats_proto_sha", mutate_event_stats_proto_sha),
    ("event_stats_commit", mutate_event_stats_commit),
    ("event_stats_events_per_order", mutate_event_stats_events_per_order),
    ("event_stats_payload_per_order", mutate_event_stats_payload_per_order),
    ("event_stats_capture_per_order", mutate_event_stats_capture_per_order),
    ("replay_build_commit", mutate_replay_build_commit),
    ("replay_build_proto_sha", mutate_replay_build_proto_sha),
    ("replay_median", mutate_replay_median),
    ("replay_model_error", mutate_replay_model_error),
    ("repeated_order", mutate_repeated_order),
    ("invalid_order", mutate_invalid_order),
    ("decision_extra_retention", mutate_decision_extra_retention),
    ("decision_missing_retention", mutate_decision_missing_retention),
    ("decision_build_commit", mutate_decision_build_commit),
    ("decision_default_sha", mutate_decision_default_sha),
    ("decision_proto_sha", mutate_decision_proto_sha),
    ("decision_missing_fallback", mutate_decision_missing_fallback),
]


def main() -> int:
    base = verify.RESULTS
    failures = []
    with tempfile.TemporaryDirectory() as tmp:
        passing = Path(tmp) / "passing"
        shutil.copytree(base, passing)
        try:
            if run_verify(passing) != 0:
                failures.append("passing control returned nonzero")
        except Exception as exc:  # noqa: BLE001
            failures.append(f"passing control raised {type(exc).__name__}: {exc}")
        for name, mutate in CASES:
            case_dir = Path(tmp) / name
            shutil.copytree(base, case_dir)
            try:
                mutate(case_dir)
            except Exception as exc:  # noqa: BLE001
                failures.append(f"{name}: mutation failed {type(exc).__name__}: {exc}")
                continue
            try:
                rc = run_verify(case_dir)
            except AssertionError:
                continue
            except Exception as exc:  # noqa: BLE001
                failures.append(f"{name}: verifier crashed {type(exc).__name__}: {exc}")
                continue
            if rc == 0:
                failures.append(f"{name}: tamper accepted (rc=0)")
    if failures:
        print("E03 tamper tests FAILED:")
        for item in failures:
            print(" -", item)
        return 1
    print(f"E03 tamper tests passed: {len(CASES)} tamper cases rejected; passing control accepted")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
