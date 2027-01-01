# Simultaneous mutable windows into separate fields

On macOS 27.3 arm64 with Rust 1.100.1 and Clang 23, proof `203b2816` rejected the two separate vectors with E0404 twice. The same-field, parent and backing-vector mutation controls already failed as required. Change `76fdd041` compares the owner field prefix of every possible pair of sources. A common prefix or a projection through an index or range remains potentially overlapping.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
set -e
cargo test --offline --locked -p slime-check --lib --test borrowed_storage --test l02_review_check
cargo clippy --offline --locked -p slime-check --lib --no-deps -- -D warnings
cargo build --offline --locked -p slime-cli
input=crates/slime-check/tests/field_windows.slime
for engine in vm jit native; do
    target/debug/slime run "$input" --backend "$engine" --no-record
done
target/debug/slime build "$input" --target wasm -o target/wasm
node - <<'JS'
const mod = new WebAssembly.Module(require("fs").readFileSync("target/wasm/field_windows.wasm"));
const api = new WebAssembly.Instance(mod).exports;
const result = api.main();
const trap = new DataView(api.memory.buffer).getUint32(api.__slime_trap_code.value,true);
console.log("wasm",result,trap);
if (result || trap) process.exit(1);
JS
stat -f %z target/wasm/field_windows.wasm
```

All 48 checks passed, including simultaneous read and write windows. Strict library Clippy passed. The debug CLI build took 52.07 seconds. VM, JIT, native and Wasm all returned zero. Wasm reported no trap and occupied 2,520 bytes. No runtime checks or copies were added. This addresses one compiler diagnostic encountered during the Fuzzy port. Package equivalence remains a separate check.
