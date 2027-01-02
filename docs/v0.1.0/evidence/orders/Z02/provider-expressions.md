# Providers inside expressions

On e40ddc93 direct statements worked but let initializers, arguments
and assignments failed E_MISSING_CAPABILITY in test MIR. Assertions
failed E0315 during checking. The test path walked only a subset of
expressions. The checker and both function and test lowering now share
the same lexical traversal (2b7092b1). Provider validation also inspects
ranges, interpolations and enum arguments. Nested grants never authorize
sibling calls. Fixed clock bindings do not require a host clock.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export SLIME_BIN="$PWD/target/debug/slime"
cargo build --locked --offline -p slime-cli
cargo test --locked --offline -p slime-lower --test provider_expressions --test test_provider_scope
cargo clippy --locked --offline --no-deps -p slime-lower --test provider_expressions -- -D warnings
cargo clippy --locked --offline --no-deps -p slime-hir -p slime-check -p slime-lower --lib -- -D warnings
"$SLIME_BIN" test crates/slime-lower/tests/provider_expressions.slime --backend vm --no-record --json
"$SLIME_BIN" test crates/slime-lower/tests/provider_expressions.slime --backend jit --jobs 2 --no-record --json
```

The independent reviewer added a 78th Blood test in the port23 review.
With that source file, the pinned package from the K-means evidence
and the reader built at 9ac9e649, the focused rerun is

```sh
cp "$REVIEW_TREE/crates/slime-port/tests/review_kmeans_given.blood" "$OUT/source/pkg/kmeans/"
"$PORT" pkg blood "$OUT/source/pkg/kmeans" -o "$OUT/review-kmeans-slime" --json
"$SLIME_BIN" check "$OUT/review-kmeans-slime" --json
"$SLIME_BIN" test "$OUT/review-kmeans-slime" --backend jit --filter 'given centers keep labels' --jobs 2 --no-record --json
```

On macOS 27.3.1 arm64, Rust 1.100.1 and LLVM 23.1.8 all four cases
passed on VM and JIT, three focused Rust checks and the existing
four-engine control passed, and lint was clean. The reviewer's entire
translated package checked and its 78th test passed in 3.60 s with no
reuse. The debug CLI built in 43.26 s and was 179,595,872 bytes.
Hardware qualification and provider capture in separately compiled
closures are outside this test.
