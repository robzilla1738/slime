"""Observe the interpreter counter and distinguish compiled execution."""
import json
from pathlib import Path
import subprocess
import tempfile

from vec_capacity import SLIME, WASM


def test_steps():
    with tempfile.TemporaryDirectory() as work:
        file = Path(work) / "main.slime"
        file.write_text(Path(__file__).with_suffix(".slime").read_text())
        for backend, expected in [("vm", 1), ("jit", 0), ("native", 0)]:
            out = subprocess.check_output(
                [SLIME, "run", file, "--backend", backend, "--no-record", "--json"],
                cwd=work,
            )
            result = json.loads(out)["result"]
            print(backend, result, flush=True)
            assert result == expected
        subprocess.run([SLIME, "build", file, "--target", "wasm", "-o", "out"],
                       cwd=work, check=True, stdout=subprocess.DEVNULL)
        subprocess.run(["node", "-e", WASM], cwd=work, check=True)
        file.write_text("fn main() { let invalid = vm_steps(0u64) }")
        out = subprocess.run([SLIME, "check", file], cwd=work, capture_output=True)
        assert out.returncode and b"E0309" in out.stderr, out.stderr


if __name__ == "__main__":
    test_steps()
