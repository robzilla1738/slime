# Z01 reverse character predicates

At b960ccd5 the Rust result was 60 while Slime rejected two predicate
searches with E0310 and a downstream match with E0312. A custom
receiver control passed. At 5bb74f13 the translated callback receives
Unicode scalars in reverse order, stopping immediately on a match.
Walking UTF-8 continuation bytes separately retains the original
byte index. The callback counter covers both early success and no
match, alongside empty text, ASCII and multi-byte inputs.

On macOS 27.3.1 arm64, Rust 1.100.1, LLVM 23.1.8 and Node 26.15.1 with
Slime SHA-256
`fa2be42696484b85b9908803f7708f8433c6783a90604f7e9ea72df13d16ea52`,
VM, JIT, native and Wasm returned 60. Wasm measured 4,255 bytes with
no trap. Ten focused tests passed in 7.379 s including compilation.
Scoped strict Clippy passed. The debug translator grew from 12,539,376
to 12,539,472 bytes. Checked HIR translation took 1.982 s under load.
The diagnostics dependency still fails with 547 errors, down from
549 at d484733b. Both the missing predicate search and downstream
non-exhaustive match disappeared. Check log SHA-256
`19f8537055f0fdcd7e03640ccd4e613b055ec50475747925c2209a524ada6872`.

Slime chars() materializes a temporary character vector before the
backward scan. Allocation and speed parity remain open. Move closures,
explicit returns, GPU, full corpus and release costs are outside this
proof.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=1
export SLIME_BIN="$PWD/../jan-dispatch/target/release/slime"
cargo clippy -q --offline --locked -p slime-migrate --lib --test z01_text_predicate --no-deps -- -D warnings
time cargo test -q --offline --locked -p slime-migrate --test z01_text_predicate --test z01_map_or --test z01_utf8_boundary --test z01_ascii
wc -c target/debug/slime-migrate
time target/debug/slime-migrate crate crates/slime-hir -o target/pred-hir --check-rust --json >target/pred-hir.json
"$SLIME_BIN" check target/pred-hir/deps/slime_diagnostics --offline >target/pred-diag.log 2>&1
grep -c '^error' target/pred-diag.log
shasum -a 256 target/pred-diag.log
"$SLIME_BIN" build target/tmp/text_predicate.slime --target wasm --out target/pred-wasm >target/pred-wasm.log 2>&1
node -e 'const api = new WebAssembly.Instance(new WebAssembly.Module(require("fs").readFileSync("target/pred-wasm/text_predicate.wasm"))).exports; console.log(api.main(), new DataView(api.memory.buffer).getUint32(api.__slime_trap_code.value,true));'
```
