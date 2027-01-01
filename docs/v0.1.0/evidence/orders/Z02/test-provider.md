# Explicit task provider in a test

A test using `with { Tasks: pool }` around a function that declares `uses { Tasks }` failed MIR verification with E_MISSING_CAPABILITY. The frontend accepted the scoped provider, but the MIR test wrapper only collected the provider expression's value name. The test wrapper now records its explicitly named capability.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo test -q --offline --locked -p slime-lower --test test_provider_scope --test lock_cb_needs -- --test-threads=1
cargo clippy -q --offline --locked -p slime-lower --lib --test test_provider_scope --no-deps -- -D warnings
cargo build -q --offline --locked -p slime-cli
```

The new test failed before the change and passed afterward on macOS arm64, Rust 1.100.1. The existing lock capability controls and strict lint passed. A separate package level provider lookup issue remains open in the Blood K-means conversion.
