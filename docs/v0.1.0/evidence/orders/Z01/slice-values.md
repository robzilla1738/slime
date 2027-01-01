# Borrowed Rust sequence reads

At `7060116f`, the three lookups emitted unresolved copied and cloned calls, while uncertain-ownership controls kept their diagnostics. At `f02517e2` the translator uses the fact that Slime get returns an optional value. Indexing preserves a single evaluation. First and last reads use checked indices, with subtraction saturating to zero on empty input.

Darwin 27.3 arm64, Rust 1.100.1 and LLVM 23.1.8. SLIME points to the seed executable built at 34fcce2f.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
SLIME_BIN="$SLIME" cargo test --locked --offline -p slime-migrate --test z01_slice_values --test z01_review_cedar_wave5_adversarial --test z01_closure5_regressions --test z01_round2_regressions
cargo clippy --offline --locked -p slime-migrate --lib --test z01_slice_values --no-deps -- -D warnings
cargo build --locked --offline -p slime-migrate
wc -c target/debug/slime-migrate
cat >target/lookup.rs <<'RS'
pub fn sample(xs: &[i32], i: usize) -> i32 {
    let first = xs.first().copied().unwrap_or(40);
    let last = xs.last().cloned().unwrap_or(50);
    let value = xs.get(i).copied().unwrap_or(60);
    first * 100 + last * 10 + value
}
pub fn tail(v: &Vec<i32>) -> i32 {
    v.last().copied().unwrap_or(7)
}
RS
cat >target/lookup_test.rs <<'RS'
include!("lookup.rs");
fn main() {
    let mut v = vec![];
    println!("{}", sample(&v, 0) + tail(&v));
    v.extend([1, 7, -2]);
    println!("{}", sample(&v, 1) + tail(&v));
    println!("{}", sample(&v, 3));
}
RS
rustc --edition=2021 target/lookup_test.rs -o target/ref_lookup
target/ref_lookup
target/debug/slime-migrate file target/lookup.rs -o target/lookup.slime
cat >>target/lookup.slime <<'SLIME'
fn main() {
    let mut v: Vec<i32> = Vec.new()
    println(sample(v.as_slice(), 0usize) + tail(v))
    v.push(1i32)
    v.push(7i32)
    v.push(-2i32)
    println(sample(v.as_slice(), 1usize) + tail(v))
    println(sample(v.as_slice(), 3usize))
}
SLIME
for be in vm jit native; do "$SLIME" run target/lookup.slime --backend "$be" --no-record || exit 1; done
```

Nineteen focused tests passed in 0.49 seconds of test execution. Strict scoped Clippy passed. Rust, VM, JIT and native each returned 4567, 85 and 140. The development migrator grew from 10,089,552 to 10,106,320 bytes. No qualified timing or size claim.

Nontrivial Clone implementations, arbitrary optional references, pointer collections, ambiguous indexes and last on receivers that might have side effects remain diagnostic. The full external corpus and whole-crate targets remain open.

Review returned the first change because a trait on a vector can override the slice method and a renamed import can rebind Vec. The test at 8119811d reproduced silent conversion. The dispatcher now checks for interfering methods, unresolved imports and qualified vector lookalikes across the parsed file. This conservatively retains diagnostics even for unrelated unresolved imports. Repeating the same commands above passed 20 tests, strict Clippy and all Rust/Slime answers. The development binary measured 10,216,784 bytes.
