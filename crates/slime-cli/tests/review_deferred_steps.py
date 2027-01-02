"""A deferred call is charged even when cleanup begins on an early return."""
import os
from pathlib import Path
import runpy
import subprocess
import tempfile

CLI = Path(os.environ["SLIME_BIN"]).resolve()
HERE = Path(__file__).resolve().parent
PROGRAM = (HERE.parents[1] / "slime-lower/tests/review_deferred_steps.slime").read_text()


def test_deferred_steps():
    check = runpy.run_path(str(HERE / "vec_capacity.py"))["test_capacity"]
    check.__globals__["PROGRAM"] = PROGRAM
    check()
    with tempfile.TemporaryDirectory() as folder:
        file = Path(folder) / "main.slime"
        file.write_text(PROGRAM.replace("cleanup(1usize", "cleanup(987usize"))
        for backend in ("vm", "jit", "native"):
            run = subprocess.run([CLI, "run", file, "--no-record", "--backend", backend],
                                 cwd=folder, text=True, capture_output=True, timeout=20)
            assert run.returncode and "Panic (5)" in run.stderr, run
            if backend != "native":
                assert "step limit exceeded" in run.stderr
        subprocess.run([CLI, "build", file, "--target", "wasm", "-o", "out"],
                       cwd=folder, check=True, capture_output=True, timeout=20)
        runner = HERE.parents[2] / "conformance/wasm_runner.mjs"
        run = subprocess.run(["node", runner, Path(folder) / "out/main.wasm"],
                             text=True, capture_output=True, timeout=20)
        assert run.returncode and "trap code 5" in run.stderr + run.stdout, run


if __name__ == "__main__":
    test_deferred_steps()
