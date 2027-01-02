# Structural comparison through recursive sequences

At ac1e0d76 the nested array and map example produced E0323 during
lowering. Empty vectors still ran. A compiler-generated helper now compares
borrowed sequences at recursive edges. It registers its signature before
compiling its body. The probe uses equal and unequal nested values, checks
different variants, reads both operands repeatedly and checks allocation
counts. The full translated MessagePack tests still require loan forwarding,
array coercions and mutable captures.

On Darwin 27.3 arm64, Rust 1.100.1, LLVM 23.1.8 and Python 3.15.3,
the full probe took 1.02 s. VM, JIT, native and Wasm returned zero.
No Wasm trap fired. Strict lowering lint passed. The development binary was
166784992 bytes. Final speed, size and deep recursion qualification remain open.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo build -q --offline --locked -p slime-cli
cargo clippy -q --offline --locked -p slime-lower --no-deps --lib -- -D warnings
export SLIME_BIN="$PWD/target/debug/slime"
python3 -B - <<'PY'
from pathlib import Path
import runpy
check = runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
check.__globals__["PROGRAM"] = Path("crates/slime-lower/tests/tree_eq.slime").read_text()
check()
PY
wc -c "$SLIME_BIN"
```

Implementation 9d384864.
