# Z01 standard FromStr conversion

At a9f277e0 a Rust reference produced 42 from two successful parses
and one error. The translated program failed on E0211, while its
local trait control passed. 2d46c95b added independent collision and
custom receiver controls. 2fd7d2be and 7a258ccd map an unambiguous,
nongeneric standard implementation to an inherent parser. The method
keeps its original body and resolves Self::Err to the associated type.
An explicit parse target on a known text value uses the same parser.

On macOS arm64 27.3.1, Rust 1.100.1, LLVM 23.1.8 and Slime SHA-256
`fa2be42696484b85b9908803f7708f8433c6783a90604f7e9ea72df13d16ea52`,
all 12 parser, display and alias tests passed in 3.125 s including
build time. VM, JIT and native matched Rust. Strict focused Clippy passed.
Debug translator size grew from 11,655,920 bytes at ce4f866d to
11,811,312 bytes. Translation took 2.403 s under load. HIR package
checking still fails with 9 errors, down from 10. Only the unrecognized
FromStr trait in Edition disappeared. Check log SHA-256
`c138eb5a91122e3d1b038dde5e6115e3eb0c41c923210268afff3407cfe0f559`.

Implicit parse targets, generic parsers, competing methods, cross-module
parser lookup, Wasm, full corpus coverage and quiet release timing
remain open.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=1
export SLIME_BIN="$PWD/../jan-dispatch/target/release/slime"
cargo build -q --locked --offline -p slime-migrate
wc -c target/debug/slime-migrate
time cargo test -q --locked --offline -p slime-migrate --test z01_from_str --test z01_display --test review_display_edges
cargo clippy -q --offline --locked -p slime-migrate --lib --test z01_from_str --no-deps -- -D warnings
time target/debug/slime-migrate crate crates/slime-hir -o target/parse-slim --json >target/parse-slim.json
"$SLIME_BIN" check target/parse-slim --offline >target/parse-slim.log 2>&1
grep -c '^error' target/parse-slim.log
shasum -a 256 target/parse-slim.log
```
