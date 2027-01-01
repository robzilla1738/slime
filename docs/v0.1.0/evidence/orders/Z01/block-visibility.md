# Z01 block item visibility during cycle extraction

At b5cc5016 a plain module kept its private declarations, but extracting
the shared parent into _crate_root added three E0324 errors. A local
constant, function and nested constant had all become public. At
61d9f059 only the shared parent function is promoted. Its nested items
retain lexical scope. Slime checks the complete translated test package.

On macOS arm64 27.3.1, Rust 1.100.1, LLVM 23.1.8 and Slime SHA-256
`fa2be42696484b85b9908803f7708f8433c6783a90604f7e9ea72df13d16ea52`,
the two visibility tests passed in 0.04 s. Four cycle tests passed in
3.906 s including build time. Scoped strict Clippy passed. The debug
translator grew from 11,985,296 bytes at e43dec41 to 11,985,488.
Translation took 1.579 s under load. The HIR package still fails with
6 errors, down from 7. Only the forbidden block export disappeared.
Check log SHA-256
`5954c0f735c198cd919beb4d31afcc75d9e0aa5fc95ac36949b8a1cf6449f560`.

OnceLock storage, generated constants, full corpus checks and quiet
release measurements remain open. The static storage diagnostic remains.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=1
export SLIME_BIN="$PWD/../jan-dispatch/target/release/slime"
cargo test -q --offline --locked -p slime-migrate --test z01_block_visibility
cargo clippy -q --offline --locked -p slime-migrate --lib --test z01_block_visibility --no-deps -- -D warnings
cargo build -q --offline --locked -p slime-migrate
wc -c target/debug/slime-migrate
time cargo test -q --offline --locked -p slime-migrate --test z01_closure2_regressions --test z01_closure2_rev_adversarial --test z01_closure4_regressions --test z01_closure5_regressions cycle
time target/debug/slime-migrate crate crates/slime-hir -o target/block-vis-hir --json >target/block-vis-hir.json
"$SLIME_BIN" check target/block-vis-hir --offline >target/block-vis-hir.log 2>&1
grep -c '^error' target/block-vis-hir.log
shasum -a 256 target/block-vis-hir.log
```
