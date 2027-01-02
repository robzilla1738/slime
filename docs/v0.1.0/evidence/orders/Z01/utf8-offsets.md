# Z01 UTF-8 offsets and reverse searches

At f2bbbdf6 Rust returned 96 while Slime rejected eight text calls with
E0310. The custom-method control passed. At d07853a2 the translator
emits helpers for known text receivers, preserving byte offsets, empty
matches, overlapping matches and the inclusive boundary at the end.
A source declaration deliberately collides with the helper name.
The VM, JIT and native engines matched Rust. Wasm in Node matched all
three related fixtures with zero traps. Boundary, text and Option runs
returned 96, 45 and 42 in binaries of 3,788, 5,415 and 1,567 bytes.

Nine focused tests passed in 12.014 s including compilation. Strict scoped
Clippy passed. The debug translator went from 12,448,608 to 12,447,584
bytes on macOS arm64 27.3.1, Rust 1.100.1, LLVM 23.1.8, Node 26.15.1
and Slime SHA-256
`fa2be42696484b85b9908803f7708f8433c6783a90604f7e9ea72df13d16ea52`.
Checked HIR translation took 2.328 s under load. The diagnostics
dependency still has 558 errors, down from 567 at 8869109b. Resolving
ten calls exposed one more missing map_or. Check log SHA-256
`f859f94752552f374ef2909ce4e39357b6192d3919e1d20483423a0bcb014081`.

The reverse scan compares candidate byte sequences directly. Long
repeated prefixes can cost more than Rust's optimized search. Dynamic
character conversion uses a temporary string. Predicate search, GPU,
corpus targets, quiet performance and release size remain open.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=1
export SLIME_BIN="$PWD/../jan-dispatch/target/release/slime"
cargo clippy -q --offline --locked -p slime-migrate --lib --test z01_utf8_boundary --no-deps -- -D warnings
time cargo test -q --offline --locked -p slime-migrate --test z01_option_patterns --test z01_text_patterns --test z01_utf8_boundary --test z01_float_bounds
wc -c target/debug/slime-migrate
for name in utf8_boundary text_patterns option_patterns; do
    "$SLIME_BIN" build target/tmp/$name.slime --target wasm --out target/utf8-wasm >target/$name-wasm.log 2>&1
    node -e 'const api = new WebAssembly.Instance(new WebAssembly.Module(require("fs").readFileSync(process.argv[1]))).exports; console.log(process.argv[1], api.main(), new DataView(api.memory.buffer).getUint32(api.__slime_trap_code.value,true));' target/utf8-wasm/$name.wasm
done
time target/debug/slime-migrate crate crates/slime-hir -o target/utf8-hir --check-rust --json >target/utf8-hir.json
"$SLIME_BIN" check target/utf8-hir/deps/slime_diagnostics --offline >target/utf8-diag.log 2>&1
grep -c '^error' target/utf8-diag.log
shasum -a 256 target/utf8-diag.log
```
