# Z01 first items of temporary text iterators

At 229b75d9 a custom iterator control passed, but the translated
fixture raised four E0405 errors and one missing byte iterator method.
Rust returned 10. At 99344fd4 first character and byte use immutable
lookup, while split takes the prefix before the first match or the
whole input. An empty delimiter produces an empty first segment.
This avoids allocating all segments or requiring a mutable iterator.

VM, JIT, native and Wasm returned 10 with no Wasm trap. Six tests
passed in 3.196 s including compilation and scoped strict Clippy passed.
On macOS 27.3.1 arm64, Rust 1.100.1, LLVM 23.1.8 and Node 26.15.1 with
Slime SHA-256 `fa2be42696484b85b9908803f7708f8433c6783a90604f7e9ea72df13d16ea52`,
debug translator size went from 12,539,472 to 12,539,072 bytes.
Checked HIR translation took 2.222 s under load. Checking diagnostics
still fails with 540 errors, down from 547 at 34e08444. All seven
temporary next errors disappeared. Check log SHA-256
`3c034e40b6fcc616e729e5bc01f097d0da237308a431224c564ac42369f5acbc`.

Persistent iterator state and predicate delimiters are outside this
proof. Slime chars() still materializes a temporary vector. GPU,
corpus targets, release cost and quiet timing remain open.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=1
export SLIME_BIN="$PWD/../jan-dispatch/target/release/slime"
cargo clippy -q --offline --locked -p slime-migrate --lib --test z01_first_text_item --no-deps -- -D warnings
time cargo test -q --offline --locked -p slime-migrate --test z01_first_text_item --test z01_text_predicate --test z01_utf8_boundary
wc -c target/debug/slime-migrate
time target/debug/slime-migrate crate crates/slime-hir -o target/first-hir --check-rust --json >target/first-hir.json
"$SLIME_BIN" check target/first-hir/deps/slime_diagnostics --offline >target/first-diag.log 2>&1
grep -c '^error' target/first-diag.log
shasum -a 256 target/first-diag.log
"$SLIME_BIN" build target/tmp/first_text_item.slime --target wasm --out target/first-wasm >target/first-wasm.log 2>&1
node -e 'const api = new WebAssembly.Instance(new WebAssembly.Module(require("fs").readFileSync("target/first-wasm/first_text_item.wasm"))).exports; console.log(api.main(), new DataView(api.memory.buffer).getUint32(api.__slime_trap_code.value,true));'
```
