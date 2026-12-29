#!/usr/bin/env python3
"""Failing and passing controls for the H01 verification harness.

``broken-*`` commands run deliberately broken implementations and succeed only
when the independent invariants catch the defect.  ``valid`` is the passing
control.  ``all`` runs every control.  These controls are also exercised by
``tests/test_controls.py``.
"""

from __future__ import annotations

import argparse
from datetime import datetime, timezone
import json
import sys

from merge_queue import MergeQueue
from simulate import (
    _make_random_plan,
    _load_swarm_module,
    simulate,
    verify_claim_event,
    verify_ledger_state,
)


class NoGateQueue(MergeQueue):
    """Broken queue used as a failing control: it skips the gate."""

    def _gate_commit(self, commit: str, tree: str, gate_spec):
        return True, "control: gate bypassed"


def broken_queue_no_gate(agents: int = 30, orders: int = 12, seed: int = 7) -> dict:
    result = simulate(
        agents=agents,
        seed=seed,
        orders=orders,
        plan="random",
        queue_cls=NoGateQueue,
    )
    red = [item for item in result["violations"] if "main line red" in item]
    return {
        "control": "broken-queue-no-gate",
        "caught": bool(red),
        "red_commits": len(red),
        "sample": red[:3],
        "violations": len(result["violations"]),
    }


def _two_order_jobs():
    return {
        "A01": {
            "id": "A01",
            "needs": [],
            "locks": ["shared"],
            "anchors": ["src/a.rs"],
            "writes": [],
        },
        "A02": {
            "id": "A02",
            "needs": [],
            "locks": ["shared"],
            "anchors": ["src/b.rs"],
            "writes": [],
        },
    }


def broken_overlap(now=None) -> dict:
    now = now or datetime(2026, 12, 28, tzinfo=timezone.utc)
    jobs = _two_order_jobs()
    state = {
        "accepted": {},
        "provisional": {},
        "review": {},
        "held": {},
        "active": {
            "A01": {
                "agent": "broken-1",
                "branch": "b1",
                "since": "2026-12-28T00:00:00Z",
                "until": "2026-12-29T00:00:00Z",
            },
            "A02": {
                "agent": "broken-2",
                "branch": "b2",
                "since": "2026-12-28T00:00:00Z",
                "until": "2026-12-29T00:00:00Z",
            },
        },
    }
    violations = verify_ledger_state(jobs, state, now)
    overlap = [item for item in violations if "live claims" in item or "overlap" in item or "share lock" in item]
    return {
        "control": "broken-overlap",
        "caught": bool(overlap),
        "sample": violations,
    }


def broken_unready() -> dict:
    jobs = {
        "A01": {
            "id": "A01",
            "needs": ["A02"],
            "locks": [],
            "anchors": ["src/a.rs"],
            "writes": [],
        },
        "A02": {
            "id": "A02",
            "needs": [],
            "locks": [],
            "anchors": ["src/b.rs"],
            "writes": [],
        },
    }
    event = verify_claim_event(jobs, "A01", done_before=set(), review_before=set())
    state = {
        "accepted": {},
        "provisional": {},
        "review": {},
        "held": {},
        "active": {
            "A01": {
                "agent": "broken-1",
                "branch": "b1",
                "since": "2026-12-28T00:00:00Z",
                "until": "2026-12-29T00:00:00Z",
            }
        },
    }
    now = datetime(2026, 12, 28, tzinfo=timezone.utc)
    state_violations = verify_ledger_state(jobs, state, now)
    unready = [item for item in event + state_violations if "unready" in item]
    return {
        "control": "broken-unready",
        "caught": bool(unready),
        "sample": event + state_violations,
    }


def valid_control(agents: int = 30, orders: int = 12, seed: int = 7) -> dict:
    result = simulate(
        agents=agents,
        seed=seed,
        orders=orders,
        plan="random",
    )
    return {
        "control": "valid",
        "passed": not result["violations"],
        "accepted": result["accepted"],
        "orders": result["orders"],
        "violations": result["violations"][:3],
    }


def run_all() -> dict:
    results = {
        "broken_queue_no_gate": broken_queue_no_gate(),
        "broken_overlap": broken_overlap(),
        "broken_unready": broken_unready(),
        "valid": valid_control(),
    }
    caught = all(
        item["caught"]
        for name, item in results.items()
        if name != "valid"
    ) and results["valid"]["passed"]
    return {"controls": results, "all_caught": caught}


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "control",
        choices=["broken-queue-no-gate", "broken-overlap", "broken-unready", "valid", "all"],
        default="all",
        nargs="?",
    )
    parser.add_argument("--agents", type=int, default=30)
    parser.add_argument("--orders", type=int, default=12)
    parser.add_argument("--seed", type=int, default=7)
    args = parser.parse_args(argv)
    if args.control == "all":
        result = run_all()
        ok = result["all_caught"]
    elif args.control == "broken-queue-no-gate":
        result = broken_queue_no_gate(args.agents, args.orders, args.seed)
        ok = result["caught"]
    elif args.control == "broken-overlap":
        result = broken_overlap()
        ok = result["caught"]
    elif args.control == "broken-unready":
        result = broken_unready()
        ok = result["caught"]
    else:
        result = valid_control(args.agents, args.orders, args.seed)
        ok = result["passed"]
    print(json.dumps(result, indent=2, sort_keys=True))
    return 0 if ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
