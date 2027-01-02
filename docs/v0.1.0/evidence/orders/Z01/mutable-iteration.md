# Mutable iteration preserves original slots

At d59db19b the emitted range and vector loops assigned to an immutable loop item and Slime rejected them with E0405. An escaping reference incorrectly appeared clean. A plain scalar read worked. At 4eb6e734 a direct mutable slice parameter also triggered M_DEREF.

Implementation b2198630 translates scalar mutable items into indexed places. Range endpoints are captured once and checked before entering the loop. Direct writes survive continue, break and early return. Unknown receivers, shadowed names, escaping item borrows, macros in the body, closures and non-scalar element types still need review.

macOS 27.3 arm64, Rust 1.100.1 and LLVM 23.1.8. Use the optimized seed at 34fcce2f for SLIME. Two older adversarial checks look specifically for a sibling CLI, so place that executable in the isolated build directory first.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
mkdir -p target/debug
cp -n "$SLIME" target/debug/slime
SLIME_BIN="$SLIME" cargo test --locked --offline -p slime-migrate --test z01_mutable_iteration --test z01_review_adversarial --test z01_review_cedar_w4b_adversarial --test z01_closure5_regressions --no-fail-fast
cargo clippy --offline --locked --no-deps -p slime-migrate --lib --test z01_mutable_iteration -- -D warnings
wc -c target/debug/slime-migrate
```

All 29 tests passed in 1.54 seconds of execution. The generated mutable slice and vector sample matched rustc output on VM, JIT and native. Strict scoped Clippy passed. Development migrator size grew from 10,240,992 to 10,402,848 bytes. The broader corpus and performance requirements remain open.

Review found that an extension trait could reverse array iteration. The initial dispatch guard covered only vectors. At bf95a043 both arrays and slices with uncertain iteration needed review. Method calls now check dispatch before lowering every receiver shape. Repeating the commands above passed all 30 cases in 2.93 seconds under load and strict scoped Clippy with unchanged binary size. Explicit reborrowing remains independent of extension methods.
