# Z01 · Portable Rust layout constants

Before this change, bf68dc39 preserved the negative control but emitted an unresolved call for a fixed-size type. The translator now folds explicit standard-library size queries over primitive types, local aliases and literal-length arrays. It leaves target-dependent pointer sizes, user functions and shadowed generics unresolved. This does not infer host layouts.

macOS 27.3 arm64, Rust 1.100.1, seed Slime 34fcce2f. Set CRATE to the cached percent-encoding 2.3.2 directory. The following uses Rust and Slime entry points around the same calculation.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo test --offline --locked -p slime-migrate --test z01_layout --test z01_closure3_regressions
cargo clippy --locked --offline -p slime-migrate --no-deps --lib --test z01_layout -- -D warnings
cargo build --offline --locked -p slime-migrate
wc -c target/debug/slime-migrate
mkdir -p target/layout
cat >target/layout/check.rs <<'RS'
use core::mem::{self, size_of as width};
type Chunk = u32;
type Row = [Chunk; 3];
const BITS: usize = 8 * mem::size_of::<Chunk>();
pub fn main_value() -> usize {
    BITS + width::<[Row; 2]>() + std::mem::size_of::<bool>()
}
RS
echo 'include!("check.rs"); fn main() { println!("{}", main_value()); }' >target/layout/runner.rs
rustc --edition=2021 target/layout/runner.rs -o target/layout/ref
target/layout/ref
target/debug/slime-migrate file target/layout/check.rs -o target/layout/main.slime
echo 'pub fn main() -> usize { main_value() }' >>target/layout/main.slime
"$SLIME" run target/layout/main.slime --no-record
target/debug/slime-migrate crate "$CRATE" -o target/layout/percent --json >target/layout/percent.json
"$SLIME" check target/layout/percent >target/layout/check.log 2>&1
grep -c '^error\[E0320' target/layout/check.log
grep -c '^error\[E0321' target/layout/check.log
```

Rust and Slime each returned 57. Twelve tests and strict scoped Clippy passed. The nine regression tests took 0.06 s and the three new tests under 0.01 s. The development migrator grew from 9,770,096 to 10,074,800 bytes. The translated external crate still fails checking, but array length errors fell from seven to five and invalid constants from eight to seven. Trait implementations, chained const calls, transmute assertions, other ABI layouts and full unedited corpus qualification remain open.

The first review returned two incorrect folds. A later import can rebind core in an earlier declaration, and a wildcard can import a type named u8. The revised resolver collects names before making any decision and leaves ambiguous wildcard and conditional imports alone. The twelve checks above and scoped Clippy passed again. The percent-encoding constant still emits 8 times 4usize. The corrected development tool is 10,089,552 bytes.
