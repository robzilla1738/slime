# Z02 exclusive slice windows

At ed401eb0, a mutable slice parameter supported sort_by, while selecting
an explicitly mutable subrange first failed with E0310. Resolving a method
alone exposed an invalid double reference in MIR. At 61396d9a the checker
requires writable storage and tracks an exclusive loan. Lowering builds
the checked subrange directly. An inferred range remains shared.

Darwin 27.3 arm64, Rust 1.100.1, LLVM 23, Node 26, Python 3.15.3.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo build --locked --offline -p slime-cli
export SLIME_BIN="$PWD/target/debug/slime"
python3 -B crates/slime-lower/tests/window_permissions.py
cargo test --locked --offline -p slime-lower --test slice_views
cargo clippy --locked --offline --no-deps --lib -p slime-check -p slime-lower -- -D warnings
stat -f %z "$SLIME_BIN"
python3 -B - <<'PY'
from pathlib import Path
import runpy
check = runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
check.__globals__["PROGRAM"] = Path("crates/slime-lower/tests/window_sort.slime").read_text()
check()
PY
```

Thirteen invalid programs rejected and nine slice regressions passed
in 1.16 seconds. Strict Clippy passed. VM, JIT, native and Wasm all
returned zero with the captured key, intact boundary elements and no
heap allocation. Debug CLI 166,721,008 bytes. Whole CBOR execution,
additional loan interactions and platform qualification remain open.
