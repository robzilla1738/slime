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

## Fixed-width wrapping powers

abbe1c34 reproduced E0321 on the associated constant in a local
declaration and left all ten fixed integer widths unevaluated. Runtime,
pointer-sized and user-defined methods passed the control. At 33618c54 a
second test caught an alias that remapped u64 to u8 and a later local
declaration shadowing a module constant. 5db5bdd6 evaluates powers with
the declared Rust integer type and leaves ambiguous types untouched.

On macOS 27.3.1 arm64, Rust 1.100.1, Clang 23.1.8, Node 26.15.1 and
the Slime binary with SHA-256
`fa2be42696484b85b9908803f7708f8433c6783a90604f7e9ea72df13d16ea52`,
all 11 focused tests passed in 1.722 s including compilation. The VM,
JIT, native and Wasm results matched Rust's 2232315406967589409.
Strict scoped Clippy passed. The debug translator grew from 11,372,672
to 11,654,704 bytes. The full translation took 1.678 s.

```sh
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_BUILD_JOBS=2
export SLIME_BIN="$PWD/../jan-dispatch/target/release/slime"
cargo build -q --offline --locked -p slime-migrate
time cargo test -q --offline --locked -p slime-migrate --test z01_wrapping_constants --test z01_layout --test z01_review_layout_imports --test z01_block_imports
cargo clippy -q --offline --locked --no-deps -p slime-migrate --lib --test z01_wrapping_constants -- -D warnings
"$SLIME_BIN" build target/tmp/constant_power.slime --target wasm -o target/wrapping-wasm
node -e 'const api=new WebAssembly.Instance(new WebAssembly.Module(require("fs").readFileSync("target/wrapping-wasm/constant_power.wasm"))).exports; if(api.main()||api.scale()!==2232315406967589409n)process.exit(1)'
wc -c target/debug/slime-migrate
time target/debug/slime-migrate crate crates/slime-hir -o target/wrapping-final --json >target/wrapping-final.json
"$SLIME_BIN" check target/wrapping-final --offline >target/wrapping-final.log 2>&1
grep -c '^error' target/wrapping-final.log
```

The whole check still fails with 11 errors compared with 12 at
e1504363. Only the EIGHT_STEPS diagnostic is gone. Log SHA-256
`ea13fe48b758f214a7c516e90b46abaa4733f93c41be9e0b590b4aa1415aedde`.
Imported operands, arbitrary constant expressions, remaining crate
errors, corpus coverage and release overhead are open.
