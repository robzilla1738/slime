# Z01 checked Cargo outputs

At 6f21c5e8 the opt-in Cargo check succeeded but the generated constants
were missing. The unchecked control preserved the unresolved include
without running a build script. At be663a66 the existing offline Cargo
preflight supplies JSON records that join output directories and manifest
paths by package ID. Root and dependency can generate different content
under identical filenames. The normal indexer sees generated declarations,
including nested byte strings and UTF-8 text, before emission.

On macOS arm64 27.3.1, Rust 1.100.1, LLVM 23.1.8 and Slime SHA-256
`fa2be42696484b85b9908803f7708f8433c6783a90604f7e9ea72df13d16ea52`,
three focused tests passed in 2.143 s including build time. Slime checked
the translated fixture and ran its test expecting 42. Scoped Clippy
passed. Debug translator size rose from 11,985,488 bytes at edd5015e
to 12,414,416 bytes. HIR translation with a warm Cargo check took
2.025 s under load. Checking still failed on the three OnceLock statics.
The previous unchecked run had six errors. Both missing length errors
and the unresolved ALL_MODULES constant disappeared in checked mode.
Check log SHA-256
`e355b0f67adbd0e32a82a97ece26003279b5244ca0ce4fc6f9c25609c1997f6a`.

This covers direct OUT_DIR concat paths with literal suffixes inside one
unambiguous Cargo output directory. Unchecked or disabled macro expansion,
custom or conditional includes and ambiguous build outputs retain the
normal diagnostics. General static storage, full corpus targets, release
size and quiet timing remain open.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=1
export SLIME_BIN="$PWD/../jan-dispatch/target/release/slime"
cargo build -q --offline --locked -p slime-migrate
wc -c target/debug/slime-migrate
time cargo test -q --offline --locked -p slime-migrate --test z01_generated --lib
cargo clippy -q --locked --offline -p slime-migrate --lib --test z01_generated --no-deps -- -D warnings
time target/debug/slime-migrate crate crates/slime-hir -o target/gen-final-hir --check-rust --json >target/gen-final-hir.json
"$SLIME_BIN" check target/gen-final-hir --offline >target/gen-final-hir.log 2>&1
grep '^error' target/gen-final-hir.log
shasum -a 256 target/gen-final-hir.log
```
