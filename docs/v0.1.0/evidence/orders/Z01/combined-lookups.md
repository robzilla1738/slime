# Shared Rust lookup dispatch

At ec91ccaf two previously independent conversions interacted. The older optional-copy conversion still ran after the new sequence conversion declined a receiver. The two reviewer cases for vector aliases and overriding trait methods failed again. Both additional tests at e724eb8c failed, including the parenthesized alias. A plain slice read remained a passing control.

At d2c78cc5 one dispatch decision controls type inference and value reads. Range indices do not infer scalar results. Recognized standard collection imports work in groups. Unresolved imports and competing methods still require review. Receivers with effects are evaluated once.

macOS 27.3 arm64, Rust 1.100.1. SLIME points to the optimized 34fcce2f compiler.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
SLIME_BIN="$SLIME" cargo test --locked --offline --no-fail-fast -p slime-migrate --test z01_review_checked_sequences --test z01_dispatch_coherence --test z01_slice_values --test z01_updates --test z01_closure5_regressions --test z01_review_cedar_wave5_adversarial
cargo clippy --offline --locked -p slime-migrate --lib --test z01_dispatch_coherence --no-deps -- -D warnings
wc -c target/debug/slime-migrate
```

All 26 passed in 0.85 seconds of test execution. Scoped strict Clippy passed. Development binary size is 10,240,992 bytes. The lightweight index cannot resolve all Rust imports or trait implementations. Full corpus verification, qualification against the last guarded result and performance remain open.
