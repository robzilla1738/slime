"""Project two bounded, order-independent task sections from H07 into Core.

Only the generator's variable operands are holes in the checked templates.
Changes to instructions, control flow, fixed constants or aliases require an
explicit review of these reductions. Expected results never enter projection.
"""

from __future__ import annotations

import argparse
from functools import reduce
import hashlib
import json
from pathlib import Path
import re

from core_ast import Program, parse
from core_interp import interpret
from runner import run_hand_slime, sha256_file


def operands(source: str, section: str, pattern: str, fingerprint: str) -> list[str]:
    marker = f"// section {section}\n"
    if source.count(marker) != 1:
        raise ValueError(f"expected exactly one {section} section")
    body = source.split(marker)[1].split("// section ")[0]
    template = re.sub(pattern, "?", body)
    if hashlib.sha256(template.encode()).hexdigest() != fingerprint:
        raise ValueError(f"unrecognized H07 {section} code")
    return re.findall(pattern, body)


def task_sum(values: list[str]) -> str:
    return "(tasks " + " ".join(f"(spawn {value})" for value in values) + ")"


def project_tasks(source: str) -> Program:
    values = operands(
        source, "tasks",
        r"(?<=counter\.fetch_add\()\d+|(?<=ch\.send\()\d+|(?<=ch2\.send\()\d+"
        r"|(?<=let par_sum = par for i in 0u64\.\.)\d+|(?<=Lock\.new\()\d+|(?<=x = x \+ )\d+",
        "239dfcc4c546d156bdecbca4d5986fa70ae313c407df36f81d89861adcc5b8f5",
    )
    a, b, first, second, x, y, count, increment, initial, delta = values
    if not 20 <= int(count) <= 80:
        raise ValueError("parallel reduction outside the H07 domain")
    # Both FIFO reads succeed before try_recv returns zero. Each parallel
    # reduction uses addition; this input range never overflows Core Int.
    terms = [
        task_sum([a, b]),
        "(add (get queue 0) (get queue 1))",
        task_sum([x, y]),
        task_sum([f"(add (mul {i} 3) 1)" for i in range(int(count))]),
        task_sum([increment] * 4),
        task_sum([f"(mul {i} {i})" for i in range(1, 5)]),
        f"(add {initial} {delta})",
        "(add (if false 1 0) (add (if true 2 0) (if false 4 0)))",
    ]
    result = reduce(lambda left, right: f"(add {left} {right})", terms)
    return parse(f"""
        (program (fn probe () -> Int
          (let mut queue (buf)
            (do (push! queue {first}) (push! queue {second}) {result}))))
    """)


def project_extra_tasks(source: str) -> Program:
    label, first, second = operands(
        source, "extra_tasks",
        r'(?<=let label: str = ")[a-z]+|(?<=ex_relay\(ch, )\d+|(?<=ex_apply\(publish, ch, )\d+',
        "8825f9c7bae5c68fa0600349ce9b6ffb3a2c7c6567939212376ecd662507ae29",
    )
    # Join readers before mutating the owner. Both channel messages fit
    # without blocking and the receiver only observes their sum.
    return parse(f"""
        (program (fn probe () -> Int
          (let mut data (buf)
            (do (push! data 3) (push! data 4) (push! data 5)
              (let total (tasks (spawn (get data 0)) (spawn (get data 1)))
                (do (set! data 0 0) (set! data 1 0) (set! data 2 0)
                  (add (add total (get data 0))
                       (add (tasks (spawn {len(label)}))
                            (tasks (spawn {first}) (spawn {second}))))))))))
    """)


def project(source: str) -> dict[str, Program]:
    return {"tasks": project_tasks(source), "extra_tasks": project_extra_tasks(source)}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--dir", required=True, type=Path)
    parser.add_argument("--slime", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    cases = []
    for path in sorted(args.dir.glob("positive_*.slime")):
        projected = project(path.read_text(encoding="utf-8"))
        answers = path.with_suffix(".expected").read_text(encoding="utf-8").splitlines()
        for section, program in projected.items():
            [value] = [int(line.split("=")[1]) for line in answers if line.startswith(section + "=")]
            result = interpret(program)
            name = f"{path.stem}_{section}"
            if result.get("status") != "ok" or result.get("value") != value:
                raise ValueError(f"{name}: expected {value}, interpreted {result}")
            cases.append((name, program, {"status": "ok", "value": value}))
    if not cases:
        parser.error("no H07 positive programs")
    backends = ["vm", "jit", "native", "wasm"]
    rows, failures = run_hand_slime(str(args.slime.resolve()), cases, str(args.out), backends)
    report = {
        "binary_sha256": sha256_file(args.slime),
        "projections": len(cases),
        "rows": rows,
        "failures": failures,
    }
    (args.out / "results.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(f"{len(cases)} projections, {len(rows)} backend/check rows, {len(failures)} failures")
    return int(bool(failures) or len(rows) != len(cases) * (1 + len(backends)))


if __name__ == "__main__":
    raise SystemExit(main())
