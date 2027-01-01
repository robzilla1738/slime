# Rust Display methods and formatting

macOS 27.3 arm64, Rust 1.100.1, seed 34fcce2f as SLIME. At 97ded970 the Rust fixture and custom trait control passed. The Slime equivalent failed with two E0211 errors and the stateful formatter did not report a diagnostic. At c37c104e both simple Display writers translated. At 2e01cc68 the Rust fixture passed but interpolating a Point in Slime emitted its field representation, failing the first formatted result. At 4949c733 direct, captured and named values call the text adapter. The reference uses a separately borrowed local for the named argument, preserving reference coverage while satisfying Clippy.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
SLIME_BIN="$SLIME" cargo test --offline --locked -p slime-migrate --test z01_display --test z01_dispatch_coherence --test z01_updates --test z01_closure5_regressions
cargo clippy --offline --locked -p slime-migrate --no-deps --all-targets -- -D warnings
wc -c target/debug/slime-migrate
```

21 tests passed, including all five format tests. Final format tests finished in 0.01 seconds and strict Clippy passed. Debug translator size increased from 10,541,520 bytes at c37c104e to 10,541,936 at 4949c733. No release-size or speed claim.

This covers direct standard Display writes and types inferred through the declaration index. Custom traits retain their names. Stateful formatters, custom flags, complex expressions, aliases outside the current import scope, ambiguous names, more crate-level integration and full migration targets remain open. The order stays provisional.
