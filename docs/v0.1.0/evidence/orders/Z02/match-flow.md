# Enum inspection and returning matches

macOS arm64, rustc 1.100.1 and LLVM 23.1.8. Both 5cd975de and
04b9582f produced E0407 on safe programs. The former inspected a tag
without binding any payload. The latter returned on every consuming arm.
389f9a79 and b4933215 separate those cases from actual ownership transfers.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo build --offline --locked -q -p slime-cli
export SLIME_BIN="$PWD/target/debug/slime"
python3 -B - <<'PY'
from pathlib import Path
import runpy
check = runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
for name in ("inspect_tag","return_match"):
    check.__globals__["PROGRAM"] = Path(f"crates/slime-check/tests/{name}.slime").read_text()
    check()
PY
python3 -B - <<'PY'
import subprocess, os, tempfile
from pathlib import Path
with tempfile.TemporaryDirectory() as work:
    src = Path(work) / 'main.slime'
    for name,old,new in [('return_match','return 7u32','()'),('inspect_tag','if let .Run { .. }','if let .Run { payload }')]:
        src.write_text(Path(f'crates/slime-check/tests/{name}.slime').read_text().replace(old,new))
        out = subprocess.run([os.environ['SLIME_BIN'],'check',src],capture_output=True)
        assert out.returncode and b'E0407' in out.stderr, out.stderr
PY
cargo test -q --locked --offline -p slime-check --test let_else_moves --test c15_review_linear_patterns && cargo clippy -q --locked --offline --no-deps -p slime-check --lib -- -D warnings
wc -c "$SLIME_BIN"
```

Zero from both programs on VM, JIT, native and Wasm. Both invalid
variants kept E0407. Three related ownership tests and scoped lint
passed. Debug CLI 167291728 bytes. Timing and release size remain open.
