# Target-specific effect checks for PR #603

The first revision at `7d524373` filtered direct calls and inference. Independent review found that the full checker still counted operations in inactive branches. Regression commits `1386a7a7` and `ef4e9f66` isolate callback bounds, suspension, destructor effects and reachability from an entry point. The fix is `bd6175fa`.

On macOS 27.3.1 arm64 with Rust and Cargo 1.100.1 and LLVM 23.1.8, run from the worktree with its own Cargo target directory. Use `ef4e9f66` for the failing control and `bd6175fa` for the fixed result.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo test --locked --offline -q -p slime-check --test target_effects
```

Before the fix four tests failed. An unreachable callback, destructor and store operation each caused E0315. Inactive sleep caused E_PARK_IN_REAL_TIME. Both controls passed. After the fix all six passed, with 0.00 s reported for the test bodies. An unknown target still requires all possible effects. Invalid types and explicit destructor calls in inactive branches still produce diagnostics.

```sh
cargo test --locked --offline -q -p slime-check --test target_effects --test l06_effects_proof --test l06_review_effects_adversarial --test d07_cleanup_proof --test d07_review_check_adversarial --test stabb_review_birch_edition_console
cargo test --locked --offline -q -p slime-check --lib effects::inference
cargo test --locked --offline -q -p slime-lower --test g01_check_gpu_source
cargo clippy --locked --offline -q -p slime-check --lib --test target_effects -- -D warnings
git diff --stat 7d524373..bd6175fa
```

The four checks passed with 49 integration tests, two inference tests, three GPU source tests and no Clippy diagnostics. The implementation added 72 lines and removed 48 across seven checker files. There are 138 lines of new tests. These are compiler checks with Linux and macOS target profiles on one host. Runtime size, compile-time performance, device and cross-platform CI qualification remain open.
