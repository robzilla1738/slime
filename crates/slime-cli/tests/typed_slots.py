"""Verify owned handles using the same four-engine exit/wasm-trap oracle."""
from pathlib import Path
import runpy

HERE = Path(__file__).resolve().parent
CASES = HERE.parents[1] / "slime-lower" / "tests"


def test_slots():
    check = runpy.run_path(str(HERE / "vec_capacity.py"))["test_capacity"]
    for name in ["handle_slots", "handle_worker"]:
        print(name, flush=True)
        check.__globals__["PROGRAM"] = (CASES / f"{name}.slime").read_text()
        check()


if __name__ == "__main__":
    test_slots()
