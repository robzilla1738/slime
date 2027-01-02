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

Independent case 24a774bf failed at 3c39a1a4 with E0211 on the alias inside a grouped core import. At 7a3f53ff resolution uses the original import leaves. The Rust and Slime output both read `first={42/7} second={42/7}`. The five tests passed in 0.02 seconds, strict Clippy in 1.15 seconds and the development reader was 10,542,944 bytes. Reproduce in the staging checkout containing the independent case.

```sh
SLIME_BIN="$SLIME" cargo test --locked --offline -p slime-migrate --test z01_display --test review_display_edges
cargo clippy --offline --locked -p slime-migrate --no-deps --all-targets -- -D warnings
```

## Display writers in match arms

At 6ae5b6d2 the Rust enum returned all five expected strings, including a
quoted width. The translation reported M_DISPLAY. The stateful control
kept its diagnostic. At 41cc9074 the adapter converts a branch only if
every arm makes one terminal write and the formatter is unused elsewhere.
Nested matches preserve the original pattern order and guards. 4d0b3013
keeps the assertions and exercises a text method in a format argument
after Clippy identified a bare literal.

On macOS arm64 27.3.1, Rust 1.100.1, LLVM 23.1.8 and Slime SHA-256
`fa2be42696484b85b9908803f7708f8433c6783a90604f7e9ea72df13d16ea52`,
eight Display tests and the independent alias case passed in 0.54 s.
Strict scoped Clippy passed. Debug translator size increased from
11,654,704 to 11,655,920 bytes. The full translation took 4.583 s on a
busy machine and the HIR check still reported 10 errors. The only
change from the 11 errors at 92ae1f73 was removal of the unresolved
Display trait for TargetValue. Check log SHA-256
`06378353d039e0f9ff21b323daf61daa7b8217f2b5ae198b9ec45954329c7b95`.
Stateful and multiple writes, unsupported format modes, full corpus
coverage and quiet release measurements remain open.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=1
export SLIME_BIN="$PWD/../jan-dispatch/target/release/slime"
cargo build -q --locked --offline -p slime-migrate
cargo test -q --locked --offline -p slime-migrate --test z01_display --test review_display_edges
cargo clippy -q --offline --locked -p slime-migrate --lib --test z01_display --no-deps -- -D warnings
wc -c target/debug/slime-migrate
time target/debug/slime-migrate crate crates/slime-hir -o target/match-check --json >target/match-check.json
"$SLIME_BIN" check target/match-check --offline >target/match-check.log 2>&1
grep -c '^error' target/match-check.log
```
