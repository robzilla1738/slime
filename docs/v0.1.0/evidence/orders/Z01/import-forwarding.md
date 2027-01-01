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

## Child imports from private parent bindings

At 58348308 both Rust callers returned 42. The Slime direct control
returned 42, but the inherited case reported E0203 for a renamed
private binding, an item from a glob and an omitted Rust HashMap.
3af94ddc resolves each direct child binding to its source without
exporting the private imports. Local glob reexports are followed to
a fixed point. Conditional and ambiguous imports remain out of scope.

On arm64 macOS with Rust 1.100.1, Python 3.15.3 and Slime 2fe420a5,
both clients passed in 0.899 s, the five prior client cases and ten
Rust regressions passed, and scoped strict Clippy passed. The translator
was 10,970,112 debug bytes. The whole slime-hir translation now reaches
17 checker errors in traits, constants and block items. No E0203 remains.
Release overhead and full crate compatibility remain open.

```sh
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
export SLIME_BIN="$PWD/target/debug/slime"
cargo build -q --offline --locked -p slime-migrate
python3 -B crates/slime-migrate/tests/test_parent_bindings.py -v
for case in forwarding prelude_export module_packages; do
    python3 -B "crates/slime-migrate/tests/test_${case}.py"
done
cargo test -q --locked --offline -p slime-migrate --test z01_w4b_regressions --test z01_layout --test z01_review_layout_imports
cargo clippy -q --locked --offline --no-deps -p slime-migrate --lib -- -D warnings
wc -c target/debug/slime-migrate
target/debug/slime-migrate crate crates/slime-hir -o target/parent-bindings --json >target/parent-bindings.json
"$SLIME_BIN" check target/parent-bindings --offline
```

### Explicit imports shadow wildcard names

At a8646545 the independent Rust client selected the explicit function,
but Slime diagnosed two competing imports. For a local wildcard whose
entire export set is known, the translator now imports only names left
after explicit bindings. It leaves opaque exports alone. Both earlier
clients, the independent shadowing case (0.225 s) and strict library
Clippy passed here. Debug size was 11,014,800 bytes. Cases with opaque
reexports still need separate name resolution.

```sh
cargo build -q --offline --locked -p slime-migrate
python3 -B crates/slime-migrate/tests/test_parent_bindings.py -v
git show 2ebfdb32:crates/slime-migrate/tests/test_review_shadowed_import.py >target/check_shadow.py
SLIME_MIGRATE_BIN="$PWD/target/debug/slime-migrate" python3 -B target/check_shadow.py
cargo clippy -q --locked --offline --no-deps -p slime-migrate --lib -- -D warnings
wc -c target/debug/slime-migrate
```
