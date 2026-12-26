"""Compare two Slime binaries on identical input, with probe counting outside timing."""
import hashlib
import json
import os
from pathlib import Path
import platform
import random
import shlex
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

binaries = [Path(arg).resolve() for arg in sys.argv[1:]]
assert len(binaries) == 2
source = "pub fn scalar(x: i32) -> i32 { x + 7 }\n"


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def experiment(root):
    src = root / "engine.slime"
    src.write_text(source)
    clang = shlex.quote(shutil.which("clang"))
    wrapper = root / "clang"
    wrapper.write_text(f'''#!/bin/sh
if [ "$1" = "-target" ]; then echo "$@" >> "$COUNTER"; fi
exec {clang} "$@"
''')
    wrapper.chmod(0o755)
    counts = []
    outputs = []

    def build(index, inspect=False):
        dest = root / str(index)
        command = [binaries[index], "build", src, "--lib", "--release", "--target", "c", "--out", dest]
        env = None
        if inspect:
            counter = root / f"calls-{index}"
            command.extend(["--json", "--emit-llvm"])
            env = dict(os.environ, COUNTER=str(counter), PATH=str(root) + os.pathsep + os.environ["PATH"])
        start = time.perf_counter_ns()
        stdout = subprocess.check_output(command, env=env)
        elapsed = (time.perf_counter_ns() - start) / 1e6
        if inspect:
            info = json.loads(stdout)
            assert info["ok"]
            counts.append(sum("-emit-llvm -x c -" in line for line in counter.read_text().splitlines()))
            outputs.append({
                "files": {name: digest(dest / name) for name in ["engine.h", "engine.ll", "libengine.o"]},
                "cpu": {k: info[k] for k in ["target_cpu", "resolved_cpu", "target_features", "optimization"]},
            })
        return elapsed

    for i in (0, 1):
        build(i, True)
    assert outputs[0] == outputs[1], outputs
    assert counts == [2, 1], counts
    for i in (0, 1, 1, 0):
        build(i)
    order = [0, 1] * 15
    random.Random(610).shuffle(order)
    pairs = []
    for first in order:
        a, b = build(first), build(1 - first)
        pairs.append([b, a] if first else [a, b])
    return {"system": platform.system(), "arch": platform.machine(), "driver": digest(Path(__file__)),
            "compiler": [digest(p) for p in binaries], "source": digest(src), "probes": counts,
            "matched": outputs[0], "median_ms": [statistics.median(c) for c in zip(*pairs)],
            "median_change_ms": statistics.median(b - a for a, b in pairs),
            "first": order, "pairs_ms": pairs}


with tempfile.TemporaryDirectory(prefix="slime-probe-") as scratch:
    print(json.dumps(experiment(Path(scratch))))
