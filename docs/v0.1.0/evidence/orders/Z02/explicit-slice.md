# Mutable slice annotations

Darwin 27.3 arm64, Rust 1.100.1, Clang 23.1.8, Python 3.15.3.
Proofs 32ac0923 and 1b48904e. Before 8d59f721 the inferred slice
worked and adding the element annotation caused a MIR type error.
A user method with the same spelling also reached MIR with a shared
slice instead of being rejected by the ownership checker.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo test --offline --locked -p slime-cli --test explicit_slice
sed 's/let mut view: \[u64\]/let mut view/' crates/slime-cli/tests/explicit_slice.slime >target/inferred.slime
target/debug/slime run target/inferred.slime --no-record
SLIME_BIN="$PWD/target/debug/slime" python3 -B - <<'PY'
from pathlib import Path
import runpy
check=runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
check.__globals__["PROGRAM"]=Path('crates/slime-cli/tests/explicit_slice.slime').read_text()
check()
PY
cargo clippy --locked --offline -p slime-lower -p slime-check --lib --no-deps -- -D warnings
```

The checker and lowerer now consult the same collection loan rule.
VM, JIT, native and Wasm returned zero and saw the update through both
the local slice and owner. The user method gets E0405. Two focused tests
passed in 2.82 s after a 15 s build. Debug CLI 166491440 to 166491680
bytes. Both libraries passed lint. Release costs remain unmeasured.
