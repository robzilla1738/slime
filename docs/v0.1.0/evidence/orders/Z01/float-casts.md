# Rust floating-point casts

At 02dbcd75 widening succeeded. The unsigned and narrow casts emitted absent methods (E0310) and truncation to signed integers could trap. Commit c35285e1 emits module-local functions that evaluate the operand once, truncate its exact significand and use the target integer saturation rules for final narrowing. Keep M_LOSSY_CAST for review of the source semantics.

macOS arm64 27.3, Rust 1.100.1, LLVM 23.1.8, optimized Slime seed 34fcce2f.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
SLIME_BIN="$SLIME" cargo test --offline --locked -p slime-migrate --test z01_float_bounds
SLIME_BIN="$SLIME" cargo test --locked --offline -p slime-migrate --test z01_review_adversarial --test z01_closure2_rev_adversarial --test z01_closure3_regressions --test z01_round2_regressions
cargo clippy --locked --offline -p slime-migrate --all-targets -- -D warnings
stat -f %z target/debug/slime-migrate
```

Three cast tests passed in 1.26 seconds. 48 inputs for each of 24 pairs ran in VM, JIT, native and Wasm. The Wasm test uses private cast functions because 128-bit values cannot cross the public ABI. It checks the result and trap code and computes pointer-width expectations from Rust i32 and u32. Nested modules and an existing source helper name pass. The previous 38 regression tests and focused strict Clippy passed. Development tool size went from 10,402,848 to 10,414,864 bytes. Unknown sources, whole-project translation, compile-time cast expressions, hardware and qualification remain open.

## Mutable argument forwarding

Review found E0406 when the operand calls a function that increments its argument through a mutable reference. At 5ae773d2 only the explicit reborrow had a Slime mut marker. Index the called signature, align positions past method receivers and mark implicit reborrows. Avoid shared parameters, shadowed callbacks and ambiguous signatures.

```sh
SLIME_BIN="$SLIME" cargo test --locked --offline -p slime-migrate --test z01_forward_mut --test z01_float_bounds --test z01_mutable_iteration --test z01_review_adversarial
cargo test --locked --offline -p slime-migrate --test z01_forward_mut
cargo clippy --locked --offline -p slime-migrate --all-targets -- -D warnings
stat -f %z target/debug/slime-migrate
```

All 24 selected tests passed, followed by two forwarding tests after adding the qualified method case. Scoped strict Clippy passed. The debug tool measured 10,511,584 bytes. More complex computed reference arguments and unresolvable external signatures remain open.
