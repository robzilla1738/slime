# Z02 · Receiver captures and scalar error returns

At a818ec08 the guarded cursor errored with E_BORROW_ESCAPE and the
closure's call to consume failed with E_TYPE_MISMATCH. The simple unguarded
version passed checking. At 8ff51207 the front end and lowering use one
capture walk. User methods with a mutable receiver are included. A scalar
copied out of a borrowed record carries no storage lifetime into its own
error variant. The two full programs also depend on array conversions
from 0a481e68. 8e40a946 adds a live mutable capture conflict.

Darwin 27.3 arm64, Rust 1.100.1, LLVM 23.1.8 and Python 3.15.3. All
eight engine executions returned zero in 1.80 seconds, 25 focused checks
and strict library Clippy passed. The negative program produced E0404.
Development CLI 166798400 bytes. Five translation diagnostics remained at
the time of this check. Final release size, speed and host coverage are open.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo build --offline --locked -p slime-cli
export SLIME_BIN="$PWD/target/debug/slime"
python3 -B - <<'PY'
from pathlib import Path
import runpy
check = runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
for case in ["forward_guard", "capture_cursor"]:
    check.__globals__["PROGRAM"] = Path("crates/slime-lower/tests/" + case + ".slime").read_text()
    check()
PY
"$SLIME_BIN" check crates/slime-lower/tests/capture_exclusivity.slime --json | grep E0404
cargo test --offline --locked -q -p slime-lower --test r09_capture_lifetime --test lists_maps_closures --test t10_dyn_closures_shared_parity --test s04_review_january_callback -p slime-mir --test l02_mir_borrow
cargo clippy -q --offline --locked -p slime-lower -p slime-mir -p slime-check --lib --no-deps -- -D warnings
```
