# Capabilities in package modules

A nested package test declared a local `Tasks` capability and supplied it with `with { Tasks: pool }`. The standalone file checked, but package checking failed E0315. The package loader length-encodes its capability key and name. The entry-point check compared that qualified name to the local spelling. It now resolves the declaration's leaf name in the same source file and still requires the call to be lexically inside the provider scope. Removing the declaration remains an E0315 error.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo build -q --offline --locked -p slime-cli
SLIME_BIN="$PWD/target/debug/slime" python3 -B crates/slime-cli/tests/review_package_provider.py
cargo test -q --offline --locked -p slime-lower --test test_provider_scope
cargo clippy -q --offline --locked -p slime-check --lib --no-deps -- -D warnings
```

The nested package fixture failed on the previous compiler and passed after the change on macOS arm64 with Rust 1.100.1. The undeclared provider control was rejected. One four-engine provider test and strict Clippy passed. Cross-module providers and other platform qualification remain open.
