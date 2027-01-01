# Sequence equality

At ed8ad21d the ordinary scalar control passed. The reverse array
comparison produced E0301 and direct Vec equality failed MIR validation.
e4939af7 compares equal element types using shared views and preserves
the left borrow through evaluation of the right operand.

On macOS arm64, rustc 1.100.1 with LLVM 23.1.8.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo build --locked --offline -q -p slime-cli
export SLIME_BIN="$PWD/target/debug/slime"
cargo clippy -q --offline --locked --no-deps -p slime-check -p slime-lower --lib -- -D warnings
wc -c "$SLIME_BIN"
python3 -B - <<'PY'
import runpy
from pathlib import Path
check = runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
for name in ["vec_equal","array_equal","tree_eq"]:
    check.__globals__["PROGRAM"] = Path(f"crates/slime-lower/tests/{name}.slime").read_text()
    check()
PY
python3 -B - <<'PY'
import os,subprocess,tempfile
from pathlib import Path
with tempfile.TemporaryDirectory() as work:
    file = Path(work) / "main.slime"
    for name, code in [("reject_vector_alias", "E_ALIAS_CONFLICT"), ("array_equal", "E0301")]:
        text = Path(f"crates/slime-lower/tests/{name}.slime").read_text()
        file.write_text(text.replace("b:[u8]","b:[u16]"))
        out = subprocess.run([os.environ["SLIME_BIN"], "build",file,"-o","out"],cwd=work,capture_output=True)
        assert out.returncode and code in out.stderr.decode(), out.stderr
PY
```

All three programs returned zero on VM, JIT, native and Wasm. Overlapping
mutation and mismatched element types were rejected. Scoped Clippy passed.
The debug CLI grew from 167291760 to 167296896 bytes. Release size, cost
and full migration corpus results remain separate.
