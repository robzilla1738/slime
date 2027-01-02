# Z01 chained first-item consumers

Review of f131a12f exposed missing payload types when map_or immediately
followed next. At 8a3db04e the added Rust fixture returned 42 while
Slime rejected map_or on Option<char>, Option<u8> and Option<str>.
A custom iterator control passed. At 02ed37b5 emission and inference
use one recognizer for the complete first-item chain. The fixture
combines typed and inferred callbacks, a mutating eager default,
non-ASCII text, an empty input and a split delimiter.

On macOS 27.3.1 arm64 with Rust 1.100.1, LLVM 23.1.8, Node 26.15.1
and Slime SHA-256
`fa2be42696484b85b9908803f7708f8433c6783a90604f7e9ea72df13d16ea52`,
ten focused tests passed in 3.795 s including compilation. Scoped strict
Clippy passed. VM, JIT, native and Wasm all returned 42. The 2,803 byte
Wasm artifact ran with zero traps. Debug translator size went from
12,539,072 to 12,540,096 bytes. Checked HIR translation took 2.154 s
under load. The diagnostics dependency still fails with 538 errors,
down from 540 at f131a12f on the same CLI. Check log SHA-256
`c16df0d3faebaac2cacdb64e34792269d03a2466de297de4a503ae4c70efb85c`.

Persistent iterators, GPU, corpus, quiet speed and release size are
still open. Subsequent review resolution of `helium_review_first_item.rs`
(including the `9ce6d5a5` control, `char` type aliases, `Some`/block/`if`
`Option::map_or` receivers, early `return` callbacks, and parenthesized
borrowed `String` arguments) is recorded in
[helium-z01-closures.md](helium-z01-closures.md).

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=1
export SLIME_BIN="$PWD/../jan-dispatch/target/release/slime"
cargo clippy -q --offline --locked -p slime-migrate --lib --test z01_first_map --no-deps -- -D warnings
time cargo test -q --offline --locked -p slime-migrate --test z01_first_map --test z01_first_text_item --test z01_map_or --test z01_text_predicate
wc -c target/debug/slime-migrate
time target/debug/slime-migrate crate crates/slime-hir -o target/first-map-hir --check-rust --json >target/first-map-hir.json
"$SLIME_BIN" check target/first-map-hir/deps/slime_diagnostics --offline >target/first-map-diag.log 2>&1
grep -c '^error' target/first-map-diag.log
shasum -a 256 target/first-map-diag.log
"$SLIME_BIN" build target/tmp/first_map.slime --target wasm --out target/first-map-wasm >target/first-map-wasm.log 2>&1
node -e 'const api = new WebAssembly.Instance(new WebAssembly.Module(require("fs").readFileSync("target/first-map-wasm/first_map.wasm"))).exports; console.log(api.main(), new DataView(api.memory.buffer).getUint32(api.__slime_trap_code.value,true));'
```
