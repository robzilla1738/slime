# Z01 Rust binding order and text in Option callbacks

At 61609644 the Rust fixture returned 42. Slime rejected six character
patterns with E0301. The custom callback and non-text payload control
passed. At 00aefe82 initializers and diverging branches see the outer
scope, followed by typed pattern bindings. Inline map and and_then
callbacks receive known Option and Result payload types. Ordinary
iterator callbacks retain their existing inference.

VM, JIT and native matched Rust for missing prefixes, missing delimiters
and a Unicode marker. All 44 focused tests passed in 16.422 s including
build time. Scoped strict Clippy passed. On macOS arm64 27.3.1, Rust
1.100.1, LLVM 23.1.8 and Slime SHA-256
`fa2be42696484b85b9908803f7708f8433c6783a90604f7e9ea72df13d16ea52`,
the debug translator went from 12,449,312 to 12,448,608 bytes.
HIR translation took 2.400 s under load. Checking its diagnostics
dependency still failed with 567 errors, down from 576 at b67d27f1.
All seven remaining str versus char mismatches and two missing
to_owned methods disappeared. Test and check log SHA-256 digests
were `8b2c0a6c733c759792ad59b690bf29662480ab689a00a911bdf550e824c59069`
and `e4342d462e7b4475f89b3a9c26a8bdd3a7502f3d28df00c89b930eed3aadab57`.

A separate direct Slime probe returning a borrowed substring through
and_then failed lowering with E_BORROW_ESCAPE. The execution proof here
uses integer and boolean callback results. That lifetime case, static
storage, full engine and corpus coverage, release size and quiet timing
remain open.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=1
export SLIME_BIN="$PWD/../jan-dispatch/target/release/slime"
cargo clippy -q --offline --locked -p slime-migrate --lib --test z01_option_patterns --no-deps -- -D warnings
time cargo test -q --offline --locked -p slime-migrate --test z01_option_patterns --test z01_text_patterns --test z01_closure_regressions --test z01_closure2_rev_adversarial --test z01_closure_rev_adversarial --test z01_closure2_regressions --test z01_closure3_regressions --test z01_closure4_regressions --test z01_closure5_regressions >target/option-suites.log 2>&1
wc -c target/debug/slime-migrate
time target/debug/slime-migrate crate crates/slime-hir -o target/option-hir --check-rust --json >target/option-hir.json
"$SLIME_BIN" check target/option-hir/deps/slime_diagnostics --offline >target/option-diag.log 2>&1
grep -c '^error' target/option-diag.log
shasum -a 256 target/option-suites.log target/option-diag.log
```
