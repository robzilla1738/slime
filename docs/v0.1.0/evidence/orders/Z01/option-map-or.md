# Z01 eager Option defaults

At ad869e92 the Rust answer was 152 while Slime reported three absent
map_or methods and a tuple error. The user-defined receiver and explicit
return controls passed. During development b5d26a49 exposed a parser
panic if a typed closure parameter was spliced directly into a pattern.
At fa64a904 matching the receiver and default together evaluates each
once in Rust order, before the successful arm mutates state. Parameter
types are separated from patterns before building a fallible match.
Closures whose control flow depends on a separate return scope remain
closures.

On macOS 27.3.1 arm64, Rust 1.100.1, LLVM 23.1.8, Node 26.15.1, Slime
SHA-256 `fa2be42696484b85b9908803f7708f8433c6783a90604f7e9ea72df13d16ea52`,
all eight tests passed in 2.941 s including compilation. VM, JIT,
native and Wasm returned 152, with zero Wasm traps. Scoped strict
Clippy passed. Debug translator size grew from 12,447,584 to 12,522,064
bytes. HIR translation took 1.897 s under load. Checking diagnostics
still fails, now with 554 errors down from 558 at 391906a6. Five
errors disappeared and one non-exhaustive match followed the still
unsupported predicate rfind call. Check log SHA-256
`fb07544e0b4d242219d277187a40f27341cefdb56e8eacc2d435785770a7ad52`.

Unknown receivers, Result, move closures, macros and explicit control
flow remain open along with corpus targets, GPU, release costs and quiet
timing. This is a focused Option translation checkpoint.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=1
export SLIME_BIN="$PWD/../jan-dispatch/target/release/slime"
cargo clippy -q --offline --locked -p slime-migrate --lib --test z01_map_or --no-deps -- -D warnings
time cargo test -q --offline --locked -p slime-migrate --test z01_map_or --test z01_option_patterns --test z01_utf8_boundary
wc -c target/debug/slime-migrate
time target/debug/slime-migrate crate crates/slime-hir -o target/mapor-final-hir --check-rust --json >target/mapor-final-hir.json
"$SLIME_BIN" check target/mapor-final-hir/deps/slime_diagnostics --offline >target/mapor-final-diag.log 2>&1
grep -c '^error' target/mapor-final-diag.log
shasum -a 256 target/mapor-final-diag.log
"$SLIME_BIN" build target/tmp/map_or.slime --target wasm --out target/mapor-wasm >target/mapor-wasm.log 2>&1
node -e 'const api = new WebAssembly.Instance(new WebAssembly.Module(require("fs").readFileSync("target/mapor-wasm/map_or.wasm"))).exports; console.log(api.main(), new DataView(api.memory.buffer).getUint32(api.__slime_trap_code.value,true));'
```
