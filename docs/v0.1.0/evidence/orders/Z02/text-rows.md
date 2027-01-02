# Borrowed rows in a vector

Proof 2f4fe893 failed with E_ALIAS_CONFLICT while collecting views of short and long owned strings. The direct MIR test isolates why. A shared slice descriptor was locked along with its backing storage. Replacing the descriptor cannot move the item. The negative control still requires the loan on the array itself. Change f2a2a328 distinguishes those operations for indexed shared reads and retains inherited obligations.

Darwin 27.3 arm64, Rust 1.100.1, Clang 23.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo test --offline --locked -p slime-mir --test shared_header --test l02_review_mir
cargo clippy --offline --locked -p slime-mir --lib --test shared_header --no-deps -- -D warnings
cargo build --offline --locked -p slime-cli
export SLIME_BIN="$PWD/target/debug/slime"
python3 -B - <<'PY'
from pathlib import Path
import runpy
check = runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
check.__globals__["PROGRAM"] = Path("crates/slime-mir/tests/text_rows.slime").read_text()
check()
PY
sed '/if heap_allocs/i\
    words.push(String.from("extra"))
' crates/slime-mir/tests/text_rows.slime >target/bad.slime
"$SLIME_BIN" run target/bad.slime --no-record
"$SLIME_BIN" check crates/slime-mir/tests/text_rows_escape.slime
```

20 MIR checks passed. CLI rebuild took 18.57 seconds. All four engines returned zero without new heap allocations while collecting the three entries. The final two commands must reject with E0409 for mutation and escape. No claims about general migration coverage or timing qualification.
