# Z01 inherited imports in inline Rust modules

At 7b39d1fb the direct import control passed but Slime rejected both
nested globs with E0203. Cargo passed all three packages. At a813b8dd
an inline module inheriting a private crate alias imports the source
directly. Child declarations and explicit imports take precedence. The
parent glob remains for visible exports. Restricted and public glob
imports keep their original visibility and cannot promote a private
alias. The additional visibility control is in 14cd0610.

On macOS 27.3.1 arm64 with Rust 1.100.1, LLVM 23.1.8, Python 3.15.3
and Slime SHA-256
`fa2be42696484b85b9908803f7708f8433c6783a90604f7e9ea72df13d16ea52`,
11 focused Rust tests passed in 6.418 s including compilation. Both
Python cases passed in 1.493 s. Scoped strict Clippy passed.
The debug translator grew from 12,430,064 to 12,449,312 bytes.
Checked HIR translation took 2.212 s under load. The diagnostics
dependency still has 576 errors, down from 604 at de12016b.
Resolving 41 missing names exposed nine moved-value errors and four
tuple struct constructor failures. Check log SHA-256
`ad8aef58d3b2bc89846e2c0a65c7260dd23194334860e2a33de4b80bc4dc816b`.

This covers unconditional named private crate imports. Access to private
declarations, conditional imports and external globs remains open. The
package fixtures exercise the checker and test runner. Full engine
coverage, corpus parity, quiet timing and release size are still open.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=1
export SLIME_BIN="$PWD/../jan-dispatch/target/release/slime"
cargo clippy -q --locked --offline -p slime-migrate --lib --test z01_inline_globs --no-deps -- -D warnings
time cargo test -q --offline --locked -p slime-migrate --test z01_inline_globs --test z01_w4b_regressions --test z01_review_layout_imports
python3 -B crates/slime-migrate/tests/test_parent_bindings.py -v
wc -c target/debug/slime-migrate
time target/debug/slime-migrate crate crates/slime-hir -o target/glob-hir --check-rust --json >target/glob-hir.json
"$SLIME_BIN" check target/glob-hir/deps/slime_diagnostics --offline >target/glob-diag.log 2>&1
grep -c '^error' target/glob-diag.log
shasum -a 256 target/glob-diag.log
```
