# Private forwarding chains and public prelude modules

On macOS arm64, Rust 1.100.1, Python 3.15.3 and LLVM 23.1.8 with the
Slime CLI built at 2fe420a5. At 42529097 both native clients printed 42
but Slime rejected the cycle through a private forwarding module with
E0212. The direct case passed. b3bc23f9 routes the public root imports
to their original declarations when no private use depends on the link.
At cdecd38b an extracted prelude had no visible items when its only
export was a module alias. b9c59d8d preserves that namespace separately
from item glob exports.

```sh
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
export SLIME_BIN="$PWD/target/debug/slime"
cargo build -q --offline --locked -p slime-migrate
python3 -B crates/slime-migrate/tests/test_forwarding.py -v
python3 -B crates/slime-migrate/tests/test_prelude_export.py -v
python3 -B crates/slime-migrate/tests/test_module_packages.py -v
cargo test -q --locked --offline -p slime-migrate --test z01_w4b_regressions --test z01_layout --test z01_review_layout_imports
cargo clippy -q --locked --offline --no-deps -p slime-migrate --lib -- -D warnings
wc -c target/debug/slime-migrate
target/debug/slime-migrate crate crates/slime-hir -o target/cycle-forwarded --json >target/cycle-forwarded.json
"$SLIME_BIN" check target/cycle-forwarded --offline
```

Five package cases passed in 1.44 s, including both unchanged Rust
consumer results and an independent Slime consumer of the prelude.
Ten focused layout and import regressions and scoped Clippy passed.
Debug translator 10795840 bytes. Release costs are open.

The last check remains red. The initial cycle through forms, lower and
relower and the subsequent missing aliases module are gone. The first
remaining error is an attempt to import DefId from a parent's private
imports. Conditional and ambiguous imports, whole-crate checks and the
original open-source targets remain open.

The independent mixed prelude case returned E0202 when an inline
module inherited the root file's import context. At def19dea nested
modules retain the crate anchor and their own current module path.
After the correction Rust and Slime both printed 63. The same five
package and ten Rust cases passed and scoped lint passed. The new
debug translator measured 10796576 bytes. Run from the combined tree
with the reviewer case available.

```sh
export CARGO_TARGET_DIR="$PWD/target"
python3 -B crates/slime-migrate/tests/review_mixed_forward.py
```
