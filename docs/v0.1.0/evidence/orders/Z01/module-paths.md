# Z01 recursive sibling modules

Proof `5f429bd0` on integration `68a02adc` reproduced E0212 for a three-way
import cycle. A control with two different module-local implementations
of the same public function returned 42. On Darwin 27.3 arm64, Rust 1.100.1,
Python 3.15 and the Slime 0.0.10 seed from `34fcce2f`, implementation
`153c73f7` passes both tests in 0.525 s. The new planner occupies 6,627
source bytes. Release binary size and performance are unqualified.

Set SLIME_BIN to the absolute seed path, then run from the repository root.

```sh
cargo build --locked -p slime-migrate
python3 -B crates/slime-migrate/tests/test_module_packages.py -v
cargo clippy --locked -p slime-migrate --lib -- -D warnings
cargo test --locked -p slime-migrate --test z01_w4b_regressions
target/debug/slime-migrate crate crates/slime-hir -o target/hir-checked --json
"$SLIME_BIN" check target/hir-checked --offline
```

The new consumer gets 84 from both rustc and the unedited translated
package. It checks the package independently, preserves three doc comments
and retains a user module whose name collides with the generated name.
Clippy and four earlier regression cases pass. The final check still fails.
In slime-hir the cycle between hir.expr and hir.items is resolved, exposing
a separate cycle through forms, lower and relower. The planner covers
unconditional public leaf definitions sharing parent glob imports. Mixed
private declarations, conditional exports, explicit use cycles, the full
Rust corpus and independent review remain open. Slime still rejects
cyclic imports. No release or acceptance is requested.
