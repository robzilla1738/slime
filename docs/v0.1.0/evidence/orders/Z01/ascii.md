# Z01 Rust ASCII classification

At df215f57 Slime rejected 22 primitive method calls while the
user-defined receiver control passed. At 30688715 the translator
evaluates the receiver once and classifies its full scalar value.
The Rust reference compares 11 predicate bits for each byte and its
corresponding Unicode scalar. Two wider characters also check that
non-ASCII input cannot wrap into an ASCII class. This includes Rust's
exclusion of vertical tab from ASCII whitespace.

On macOS 27.3.1 arm64 with Rust 1.100.1, LLVM 23.1.8, Node 26.15.1
and Slime SHA-256
`fa2be42696484b85b9908803f7708f8433c6783a90604f7e9ea72df13d16ea52`,
all six focused tests passed in 2.658 s including compilation and scoped
strict Clippy passed. VM, JIT, native and Wasm each passed 514 mask
checks. The 12,432 byte Wasm program returned 514 with no trap.
The debug translator went from 12,522,064 to 12,539,376 bytes.

Checked HIR translation took 2.056 s under load. The diagnostics
dependency still has 549 errors, down from 554 at 7d6b6bfa. Eleven
ASCII method errors disappeared but six iterator callbacks still lack
a concrete Slime type for to_u32. Check log SHA-256
`20e5ca9c4d3914e82fd85a436095bfe046fbfe91a5aca32f299632d51473abe7`.
Unknown receiver types, iterator inference, corpus, GPU, quiet timing
and release costs remain open.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=1
export SLIME_BIN="$PWD/../jan-dispatch/target/release/slime"
cargo clippy -q --offline --locked -p slime-migrate --lib --test z01_ascii --no-deps -- -D warnings
time cargo test -q --offline --locked -p slime-migrate --test z01_ascii --test z01_utf8_boundary --test z01_option_patterns
wc -c target/debug/slime-migrate
time target/debug/slime-migrate crate crates/slime-hir -o target/ascii-hir --check-rust --json >target/ascii-hir.json
"$SLIME_BIN" check target/ascii-hir/deps/slime_diagnostics --offline >target/ascii-diag.log 2>&1
grep -c '^error' target/ascii-diag.log
shasum -a 256 target/ascii-diag.log
"$SLIME_BIN" build target/tmp/ascii_masks.slime --target wasm --out target/ascii-wasm >target/ascii-wasm.log 2>&1
node -e 'const api = new WebAssembly.Instance(new WebAssembly.Module(require("fs").readFileSync("target/ascii-wasm/ascii_masks.wasm"))).exports; console.log(api.main(), new DataView(api.memory.buffer).getUint32(api.__slime_trap_code.value,true));'
```
