#!/usr/bin/env python3
"""Controls for the E02 experiment.

1. verify-pair: two order-service runs have byte-identical channel/lock/wake
   logs but different HTTP/durable outputs (the conflict fixture).
2. perturb: corrupt a recorded gate order and verify the replay gate refuses it
   instead of silently accepting it.

Usage:
  python3 experiments/v010/e02/controls.py verify-pair
  python3 experiments/v010/e02/controls.py perturb --binary PATH --reference-log PATH --scenario serial --out DIR
"""
import argparse
import hashlib
import json
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import run as experiment  # noqa: E402


def sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def cmd_verify_pair(args) -> int:
    fixtures = HERE / "fixtures"
    log_a = fixtures / "conflict_run_0000.log"
    log_b = fixtures / "conflict_run_0002.log"
    res_a = json.loads((fixtures / "conflict_result_p0_wins.json").read_text())
    res_b = json.loads((fixtures / "conflict_result_p1_wins.json").read_text())
    same_log = sha256(log_a) == sha256(log_b)
    out_a = experiment.sha256_bytes(experiment.canonical_json(res_a).encode())
    out_b = experiment.sha256_bytes(experiment.canonical_json(res_b).encode())
    summary = {
        "log_sha256": sha256(log_a),
        "logs_identical": same_log,
        "result_sha256": [out_a, out_b],
        "outputs_identical": out_a == out_b,
        "p0_wins_order900": [row for row in res_a["database"]["orders"] if row[0] == "900"],
        "p1_wins_order900": [row for row in res_b["database"]["orders"] if row[0] == "900"],
        "p0_reply_status": res_a["exchanges"]["P0:reply"].split("\r\n")[0],
        "p1_reply_status": res_b["exchanges"]["P0:reply"].split("\r\n")[0],
    }
    print(json.dumps(summary, indent=2, sort_keys=True))
    return 0 if same_log and out_a != out_b else 1


def cmd_perturb(args) -> int:
    ref_log = Path(args.reference_log).resolve()
    out = Path(args.out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    lines = ref_log.read_text().splitlines()
    gate_indexes = []
    for i, line in enumerate(lines):
        parts = line.split()
        if len(parts) == 5 and int(parts[1]) < 20:
            gate_indexes.append(i)
    if len(gate_indexes) < 4:
        raise SystemExit("reference log has fewer than four gate events")
    # Perturb one post-startup gate event to an impossible kind/resource so the
    # server is live when the gate refuses the malformed order.
    choose = 20 if len(gate_indexes) > 22 else len(gate_indexes) // 2
    idx = gate_indexes[choose]
    parts = lines[idx].split()
    parts[1] = "9" if parts[1] != "9" else "6"
    parts[3] = "777"
    lines[idx] = " ".join(parts)
    bad_log = out / "perturbed.log"
    bad_log.write_text("\n".join(lines) + "\n")
    result = experiment.run_once(
        Path(args.binary),
        args.scenario,
        args.timeout_ms,
        args.workers,
        1,
        False,
        {"SLIME_E02_REPLAY": str(bad_log)},
        args.gate_timeout_ms,
    )
    stderr = result.get("stderr", "")
    gate = experiment.parse_gate_error(stderr)
    summary = {
        "perturbed_log_sha256": sha256(bad_log),
        "exit": result.get("exit"),
        "gate_error": bool(gate),
        "gate_raw": gate.get("raw"),
    }
    print(json.dumps(summary, indent=2, sort_keys=True))
    return 0 if gate else 1


def main() -> int:
    parser = argparse.ArgumentParser()
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("verify-pair")
    p = sub.add_parser("perturb")
    p.add_argument("--binary", default=str(experiment.DEFAULT_BINARY))
    p.add_argument("--reference-log", required=True)
    p.add_argument("--scenario", default="serial", choices=sorted(experiment.SCENARIOS))
    p.add_argument("--timeout-ms", type=int, default=2000)
    p.add_argument("--workers", type=int, default=4)
    p.add_argument("--gate-timeout-ms", type=int, default=1000)
    p.add_argument("--out", required=True)
    args = parser.parse_args()
    if args.command == "verify-pair":
        return cmd_verify_pair(args)
    return cmd_perturb(args)


if __name__ == "__main__":
    sys.exit(main())
