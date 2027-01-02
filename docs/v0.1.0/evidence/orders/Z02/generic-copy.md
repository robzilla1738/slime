# Generic Copy values remain available after binding

A K-means helper with `T: Copy + Shareable + Weight` failed with E0407 when a local initialized from `x: T` and the function later used `x`. At 22774a5d the new test reproduced that error. The checker now uses its established proof for generic Copy bounds when deciding whether that binding moves a value.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo test -q --offline --locked -p slime-lower --test generic_copy_local
cargo test -q --offline --locked -p slime-lower --test generic_copy_local --test aggregate_fields --test aggregate_refs -- --test-threads=1
cargo clippy -q --offline --locked -p slime-check --lib --no-deps -- -D warnings
```

On macOS arm64 with Rust 1.100.1, the generic test passed on VM, JIT, native and Wasm in 1.37 seconds. Four neighboring tests passed in 3.32 and 3.48 seconds. Strict checker lint passed. The K-means port and other generic ownership paths still need full implementation checks.
