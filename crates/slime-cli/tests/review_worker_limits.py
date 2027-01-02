"""Independent JIT budgets through scoped workers and callbacks."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile

SOURCE = """
fn repeat(n: usize) -> usize {
    let mut result = 0usize
    for i in 0usize..n { result += i }
    result
}

@max_steps(180)
test "worker budget" {
    tasks(max: 1) {
        spawn { assert repeat(801usize) == 320400usize }
    }
}
@max_steps(90)
test "short later" {
    assert repeat(1usize) == 0usize
}
@max_steps(0)
test "unlimited later" {
    assert repeat(801usize) == 320400usize
}
@max_steps(300)
test "lock callback" {
    let gate = Lock.new(0usize)
    gate.with(|mut value| { value = repeat(801usize) })
}
"""


def review(slime):
    with tempfile.TemporaryDirectory(dir=".") as td:
        root = Path(td)
        path = root / "workers.slime"
        path.write_text(SOURCE)
        for flags in ([], ["--jit-verify"]):
            cmd = [slime, "test", path.name, "--backend", "jit", "--json", "--no-record", *flags]
            run = subprocess.run(cmd, capture_output=True, text=True, cwd=root, timeout=20)
            assert run.returncode == 1 and run.stdout.startswith("{"), run
            data = json.loads(run.stdout)
            assert data["executed"] == 4 and data["passed"] == 2, data
            outcomes = {row["name"]: row for row in data["tests"]}
            for name in ("worker budget", "lock callback"):
                assert "step limit" in outcomes[name]["error"].lower(), outcomes
            for name in ("short later", "unlimited later"):
                assert outcomes[name]["passed"], outcomes


if __name__ == "__main__":
    review(Path(sys.argv[1]).resolve())
