# Named Into<String> bounds

On Darwin 27.3 arm64, Rust 1.100.1, LLVM 23.1.8, test bf1aa985 passed
the Rust reference and three previous anonymous-bound cases but reported
E0310 on A, B and T in Slime. Reader 192d3a3b translates standard bounds
on named parameters and where clauses. Locally shadowed names, unrelated
traits and non-text targets keep their original bounds.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo build --locked --offline -p slime-cli
export SLIME_BIN="$PWD/target/debug/slime"
cargo test --offline --locked -p slime-migrate --test z01_named_text --test z01_into_string --test review_text_impl
cargo clippy --offline --locked --no-deps -p slime-migrate --all-targets -- -D warnings
wc -c target/tmp/named_text.slime
```

All seven cases passed with the CLI from 58ff4211, including transferred
owned strings, borrowed input and a Unicode scalar. Strict Clippy passed.
The named fixture emitted 908 bytes and ran in 0.04 s including its
controls. Custom conversion implementations, generic impl blocks and
whole-crate migration remain open.
