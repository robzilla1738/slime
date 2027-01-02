# Constant tuple arrays with enum payloads

At a5edc871 shorthand variants in an array failed E0321. The ordinary
array comparison control still checked. At 299e23cf shorthand payloads
are checked recursively. At 8aa5879b qualified variants failed E0321.
At a96afacb declaration lookup distinguishes enum variants from methods.
Negative controls keep calls inside constructor arguments invalid.

macOS arm64, rustc 1.100.1, Python 3.15.3 and LLVM 23.1.8.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo build --offline --locked -q -p slime-cli
export SLIME_BIN="$PWD/target/debug/slime"
python3 -B - <<'PY'
from pathlib import Path
import runpy
check = runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
for case in ["const_cases","const_qualified"]:
    check.__globals__["PROGRAM"] = Path(f"crates/slime-lower/tests/{case}.slime").read_text()
    check()
import os, subprocess, tempfile
with tempfile.TemporaryDirectory() as work:
    src = Path(work)/"main.slime"
    for case, expr in [("const_qualified","6u32"), ("const_cases","3u64")]:
        ty = expr[1:]
        src.write_text(f"fn dynamic() -> {ty} {{ {expr} }}\n" +
                       Path(f"crates/slime-lower/tests/{case}.slime").read_text().replace(expr,"dynamic()",1))
        proc = subprocess.run([os.environ["SLIME_BIN"],"check",src], capture_output=True)
        assert proc.returncode and b'E0321' in proc.stderr, proc.stderr
PY
cargo test -q --offline --locked -p slime-lower --test constants
cargo clippy -q --offline --locked --no-deps -p slime-hir --lib -- -D warnings
wc -c "$SLIME_BIN"
```

Both examples returned zero in VM, JIT, native and Wasm. Both impure
cases still failed E0321. Two existing constant regressions and scoped
lint passed. Debug CLI 167151600 bytes. No general constant function
evaluation, timing or release-size qualification claimed.
