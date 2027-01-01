# Z02 · Copied cursor loans and borrowed payloads

On Apple arm64 Darwin 27.3, Rust 1.100.1, LLVM 23.1.8 and Python 3.15.3.
At 8ee6e4eb the compiler rejected immutable slice descriptors in copyable
views. At 8cef688a it misidentified the backing argument of static methods
and treated an inferred integer as moved. At 29a2dcef a cursor over a
literal invalidated its own backing after an update and a matched borrowed
payload lost the owner's lifetime. At ac7e913a a user constructor named
new reached MIR before a temporary escape was diagnosed. The empty vector
control ran throughout.

At 9c57e033 all four programs returned zero on VM, JIT, native and Wasm
with zero Wasm trap codes. The engine checks took 3.27 seconds. All 12
invalid programs were rejected and all 54 focused tests passed. Strict
Clippy passed for the three affected libraries. The unstripped development
CLI grew from 166758656 bytes at 9457f1d4 to 166760784 bytes. Final release
size and speed are unmeasured. This proves cursor behavior, not a complete
MessagePack migration. Two moves at loop exits remain in the translated suite.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo build --offline --locked -p slime-cli
export SLIME_BIN="$PWD/target/debug/slime"
python3 -B crates/slime-lower/tests/cursor_owners.py
time python3 -B crates/slime-lower/tests/cursor_engines.py
wc -c "$SLIME_BIN"
cargo test --offline --locked -q -p slime-check --test t05_views -p slime-lower --test t05_views_parity --test slice_views -p slime-mir --test l02_mir_borrow && cargo clippy -q --offline --locked -p slime-check -p slime-lower -p slime-mir --no-deps --lib -- -D warnings
```

## Review follow-up

The direct return in e02fc3b5 reached the MIR escape diagnostic without
the front-end error. The loan walk now reports E0409 on the temporary
owner itself. On the same host all 13 rejected programs, four positive
programs on all four engines, 54 Rust checks and lint passed. The engine
probes took 3.35 seconds. The review probe also passed.

```sh
python3 -B crates/slime-lower/tests/cursor_owners.py
python3 -B crates/slime-lower/tests/review_token_origins.py "$SLIME_BIN"
```
