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

### Block-scoped Rust imports

At 1051ddbd all three original Rust tests returned 42. The translated
module-level control passed. Both block cases stopped at E0324. At
cd7aff31 the translator binds known functions and enum owners privately,
then rewrites references within the Rust lexical scope. The five parity
cases cover grouped and renamed variants, enum globs, explicit precedence
in matches!, use before declaration, shadowing in a let initializer,
nested blocks and match arms, and a collision with the generated name.
The extra diagnostic test checks conditional and unknown imports. Its
initial count included a helper without imports, corrected separately in
1236617c after running both Rust cfg arms.

On arm64 macOS 27.3.1 with Rust 1.100.1, LLVM 23.1.8 and Python 3.15.3,
162 Rust tests passed in 27.025 s and 13 package cases in 3.643 s.
Strict library Clippy passed. The debug translator grew from 11,014,800
to 11,372,672 bytes. Translating slime-hir took 1.541 s. Neither release
overhead nor the project and open-source corpus targets are qualified.
The compiler was copied beside the debug translator because two test
targets require that location. Its SHA-256 was
`fa2be42696484b85b9908803f7708f8433c6783a90604f7e9ea72df13d16ea52`.

Run the first translation at cc771c8b and the second at cd7aff31,
using the same Slime binary to check both.

```sh
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_BUILD_JOBS=2
cargo build -q --locked --offline -p slime-migrate
target/debug/slime-migrate crate crates/slime-hir -o target/parent-bindings --json >target/parent-bindings.json
```

```sh
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_BUILD_JOBS=2
cargo build -q --locked --offline -p slime-migrate
cp -n ../jan-dispatch/target/release/slime target/debug/slime
export SLIME_BIN="$PWD/target/debug/slime"
shasum -a 256 "$SLIME_BIN"
cargo clippy -q --locked --offline --no-deps -p slime-migrate --lib -- -D warnings
time cargo test --locked --offline -p slime-migrate --no-fail-fast >target/block-final.log 2>&1
python3 -B -m unittest discover -s crates/slime-migrate/tests -p 'test_*.py' -v >target/block-packages-fixed.log 2>&1
wc -c target/debug/slime-migrate
time target/debug/slime-migrate crate crates/slime-hir -o target/block-final --json >target/block-final.json
for source in parent-bindings block-final; do
    "$SLIME_BIN" check "target/$source" --offline >"target/$source-fixed.log" 2>&1
    grep -c '^error' "target/$source-fixed.log"
done
```

The two checks failed with 15 and 12 errors respectively. The only
removed errors were the TokenKind group in incremental.rs, the
GpuResource reexport in forms/type/mod.rs and the BinaryOp wildcard
from slime-syntax in constants.rs. Remaining errors include a local
static, constants and missing traits. Type and trait imports, opaque
module globs, conditional bindings and unparsed macro bodies still need
work.

| Local log | SHA-256 |
| --- | --- |
| block-final.log | e1d016e21532746d3daf465616aa07022b1cfd7a872435ad3d5dc4d8eba00e91 |
| block-packages-fixed.log | 81d13f3a4a2e77e05166cc1a6850e6f222a89e3459c635403bad500cce6f10f8 |
| parent-bindings-fixed.log | 987944ccee0dc9e1ff2f337d1152a0cf58d6bf06c5caa9725c31f544571d8348 |
| block-final-fixed.log | 572a5d59e8910aff237794abc5a806ffba20ec90f17a626f50f0042e52401f0d |
