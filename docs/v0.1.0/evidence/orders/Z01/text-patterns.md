# Z01 Unicode character patterns on text

At 7fa8e796 the Rust reference produced 45 while Slime reported eight
E0301 errors. The collection and custom method control passed. At
de599607 both tests passed in 1.40 s and scoped Clippy passed. The VM,
JIT and native outputs matched Rust for a non-ASCII prefix, escaped
delimiters, runtime characters and UTF-8 byte offsets.

The debug translator grew from 12,414,416 to 12,430,064 bytes. HIR
translation took 3.557 s under load on macOS 27.3.1 arm64 with Rust
1.100.1, LLVM 23.1.8 and Slime SHA-256
`fa2be42696484b85b9908803f7708f8433c6783a90604f7e9ea72df13d16ea52`.
Checking its diagnostics dependency still fails, with 604 errors down
from 650 at 46afc079. The 46 removed errors were all E0301. Check log
digests before and after were
`11980adb6240cba30713646120bfbcec217dc5f8387a5d4c7c156d11f3691dd5`
and `c58d2c2c1c45f01fca0a721a2ac5941886a63ba96ecc50d4574b4b337d7a0296`.

Unknown receivers and dynamic split separators remain unchanged because
an iterator may outlive a temporary string. Dynamic characters in immediate
operations allocate a temporary string. Broader inference, full HIR,
Wasm and GPU parity, corpus, quiet timings and release size are open.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=1
export SLIME_BIN="$PWD/../jan-dispatch/target/release/slime"
cargo test -q --locked --offline -p slime-migrate --test z01_text_patterns
cargo clippy -q --offline --locked -p slime-migrate --lib --test z01_text_patterns --no-deps -- -D warnings
cargo build -q --offline --locked -p slime-migrate
wc -c target/debug/slime-migrate
time target/debug/slime-migrate crate crates/slime-hir -o target/text-hir --check-rust --json >target/text-hir.json
"$SLIME_BIN" check target/text-hir/deps/slime_diagnostics --offline >target/text-diag.log 2>&1
grep -c '^error' target/text-diag.log
shasum -a 256 target/text-diag.log
```
