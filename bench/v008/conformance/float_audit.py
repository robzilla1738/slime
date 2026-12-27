"""Recompute the strict floating-point corpus and reject altered results offline."""
import argparse
import json
import sys
from pathlib import Path

sys.dont_write_bytecode = True
from float_oracle import BACKENDS, SEED, corpus, digest, function, verify


def negative_controls():
    for bit in (0, 31, 63):
        for target in (*BACKENDS, "all"):
            wrong = {name: (1 << bit if target in (name, "all") else 0) for name in BACKENDS}
            try:
                verify(0, wrong)
            except ValueError:
                continue
            raise ValueError(f"accepted wrong bit {bit} from {target}")


def audit(compiler, out):
    negative_controls()
    cases = list(corpus())
    files = ["slime", "cases.json", "floats.slime", "driver", "floats.wasm", "observations.jsonl"]
    expected = dict(seed=SEED, probes=len(cases), backend_executions=len(cases) * len(BACKENDS),
                    sha256={f: digest(out / f) for f in files})
    if digest(compiler) != expected["sha256"]["slime"]:
        raise ValueError("different compiler")
    if json.loads((out / "report.json").read_text()) != expected:
        raise ValueError("report or artifact digest changed")
    if (out / "cases.json").read_text() != json.dumps(cases, indent=2) + "\n":
        raise ValueError("corpus changed")
    source = "\n".join(function(f"probe{i}", case) for i, case in enumerate(cases))
    if (out / "floats.slime").read_text() != source:
        raise ValueError("generated source changed")
    rows = (out / "observations.jsonl").read_text().splitlines()
    if len(rows) != len(cases):
        raise ValueError("incomplete observations")
    for i, (line, case) in enumerate(zip(rows, cases)):
        row = json.loads(line)
        if row["index"] != i:
            raise ValueError(f"unexpected probe at index {i}")
        verify(case["expected"], row["actual"])
    print(f"PASS {len(cases)} probes across {len(BACKENDS)} backends, 15 wrong-result controls")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    audit(args.compiler, args.output)
