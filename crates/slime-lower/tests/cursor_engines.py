from pathlib import Path
import runpy

check = runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
for name in ["copy_cursor", "cursor_advance", "cursor_literal", "borrowed_payload"]:
    print(name, flush=True)
    check.__globals__["PROGRAM"] = Path(__file__).with_name(name + ".slime").read_text()
    check()

