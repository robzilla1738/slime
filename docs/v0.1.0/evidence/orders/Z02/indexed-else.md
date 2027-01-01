# Let-else over an indexed sum

On Darwin 27.3 arm64 with Rust 1.100.1, LLVM 23.1.8 and Python 3.15.3,
136f2a65 rejected two non-consuming indexed patterns with E0401.
The existing match controls passed. Binding to a row now keeps the loan
on that row, including through a diverging mismatch branch.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo build -q --locked --offline -p slime-cli
export SLIME_BIN="$PWD/target/debug/slime"
python3 -B - <<'PY'
from pathlib import Path
import runpy
check = runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
check.__globals__["PROGRAM"] = Path("crates/slime-lower/tests/let_index.slime").read_text()
check()
PY
python3 -B crates/slime-lower/tests/indexed_else.py && cargo test -q --locked --offline -p slime-lower --test control_patterns --test borrow_cleanup --test scoped_collections && cargo clippy -q --locked --offline -p slime-check -p slime-lower --lib --no-deps -- -D warnings
wc -c "$SLIME_BIN"
```

VM, JIT, native and Wasm returned zero. Moving the payload, clearing the
owner during a live loan, and copying a whole non-Copy element failed
with E_MOVE_OUT_OF_BORROW, E_ALIAS_CONFLICT and E0401 respectively.
All 19 focused tests passed in 4.31 seconds plus scoped lint. Debug CLI
167291024 bytes versus 167290608 before. Graph migration and optimized
performance qualification remain open.
