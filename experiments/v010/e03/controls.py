#!/usr/bin/env python3
"""Passing and failing controls for the E03 verifier.

Passing control: the committed raw results verify.
Failing control: scaling the measured prototype event cost by 1.25 makes the
cost model miss the 10% bound and the verifier rejects it.
"""
from __future__ import annotations

import json
import shutil
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import verify  # noqa: E402


def run_with(results: Path) -> int:
    old = verify.RESULTS
    verify.RESULTS = results
    try:
        return verify.main()
    finally:
        verify.RESULTS = old


def main() -> int:
    base = verify.RESULTS
    with tempfile.TemporaryDirectory() as tmp:
        tmp_path = Path(tmp)
        passing = tmp_path / "passing"
        shutil.copytree(base, passing)
        if run_with(passing) != 0:
            raise SystemExit("passing control failed")
        print("passing control accepted")

        failing = tmp_path / "failing"
        shutil.copytree(base, failing)
        replay_path = failing / "replay.json"
        replay = json.loads(replay_path.read_text())
        replay["events_ns_per_pass"] = [x * 1.25 for x in replay["events_ns_per_pass"]]
        control_med = verify.median(replay["control_ns_per_pass"])
        events_med = verify.median(replay["events_ns_per_pass"])
        replay["events_median_ns_per_pass"] = events_med
        replay["events_added_ns_per_request"] = (
            (events_med - control_med) / replay["requests_covered"])
        replay_path.write_text(json.dumps(replay))
        decision_path = failing / "decision.json"
        decision = json.loads(decision_path.read_text())
        decision["measured_ns_per_request"] = replay["events_added_ns_per_request"]
        decision["relative_error"] = abs(
            decision["model_ns_per_request"] - decision["measured_ns_per_request"]
        ) / decision["measured_ns_per_request"]
        decision_path.write_text(json.dumps(decision))
        try:
            run_with(failing)
        except AssertionError as exc:
            if "cost model" not in str(exc):
                raise
            print(f"failing control rejected: {exc}")
            return 0
        raise SystemExit("failing control unexpectedly passed")


if __name__ == "__main__":
    raise SystemExit(main())
