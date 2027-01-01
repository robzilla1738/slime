# Moves that cross loop edges

At 9457f1d4, ce849db3 reproduced E0407 in a stack fold. The checker
treated a vector built inside one iteration as moved on the path that
did not break. It also lost the move of an outer vector through an
explicit alternate. Four preexisting invalid-use patterns still produced
E0407. 588b0f36 adds two cases where a continue reaches a later read.

4efb2bb7 records moves at the target loop, before a branch or match can
discard its divergent arm. Only locals in scope on entry survive a jump.
A continue carries moves to subsequent joins, while a break reaches the
exit. For loops take the scope boundary before binding each iteration's
items. The combined proof at c1e4c201 includes d272187a.

Darwin 27.3 arm64, Rust 1.100.1, LLVM 23, Python 3.15 and Node 26.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo test --offline --locked -p slime-check --test loop_move_join --test let_else_moves
cargo clippy --offline --locked -p slime-check --no-deps --lib -- -D warnings
cargo build --offline --locked -p slime-cli
export SLIME_BIN="$PWD/target/debug/slime"
stat -f %z "$SLIME_BIN"
python3 -B - <<'PY'
from pathlib import Path
import runpy
check = runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
check.__globals__["PROGRAM"] = Path("crates/slime-check/tests/loop_move_join.slime").read_text()
check()
PY
```

Six checker tests passed and strict Clippy passed. VM, JIT, native and
Wasm returned zero for the same program. The debug CLI built in 61 s
and measured 166,782,208 bytes. This checks the targeted ownership cases.
MessagePack recursive value equality, other hosts and final performance
qualification remain open.
