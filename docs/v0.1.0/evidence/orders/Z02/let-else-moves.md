# Returning mismatch paths in the ownership checker

Darwin 27.3 arm64, rustc 1.100.1, Clang 23.1.8 and Python 3.15.3.
Reproduction 54d19c06 rejected the second extraction and both owned
fallback arguments (three E0407 diagnostics). The four genuine move
controls passed. Fix fbea144d keeps moves from the initializer and
checks each fallback with the actual incoming state. Only an exiting
mismatch outside a loop restores the successful path. Loop exits and
back edges retain conservative move tracking as for one-armed if.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo test --offline --locked -p slime-check --test let_else_moves
cargo build --locked --offline -p slime-cli
SLIME_BIN="$PWD/target/debug/slime" python3 -B - <<'PY'
from pathlib import Path
import runpy
check=runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
check.__globals__["PROGRAM"]=Path('crates/slime-check/tests/let_else_moves.slime').read_text()
check()
PY
cargo clippy --locked --offline -p slime-check --test let_else_moves --no-deps -- -D warnings
```

Two tests passed after the change, including illegal uses inside the
fallback, after consumption in the initializer or success path, and
after a loop break. Both failed extractions and the successful pair
returned the expected values on VM, JIT, native and Wasm. Lint passed.
Focused test compile 3.25 s. Debug CLI rebuild 20.63 s, 166490832 to
166491440 bytes. No release timing or general loop precision claim.
