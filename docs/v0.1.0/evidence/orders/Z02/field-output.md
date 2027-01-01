# Shared input windows with a direct sibling output

On macOS 27.3 arm64 with Rust 1.100.1 and Clang 23, proof `9f025802` failed on three E0404 diagnostics for two shared slices and a mutable sibling vector. Replacing the output with either input or the whole parent already failed as required. Change `dcbe56e3` resolves raw fields and bound views together in both call checks, retaining all possible origins and ignoring coordinates relative to a reborrow.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
set -e
cargo test --offline --locked -p slime-check --lib --test borrowed_storage --test l02_review_check
cargo clippy --offline --locked -p slime-check --lib --no-deps -- -D warnings
cargo build --offline --locked -p slime-cli
input=crates/slime-check/tests/field_output.slime
for engine in vm jit native; do
    target/debug/slime run "$input" --backend "$engine" --no-record
done
target/debug/slime build "$input" --target wasm -o target/wasm
node - <<'JS'
const mod = new WebAssembly.Module(require("fs").readFileSync("target/wasm/field_output.wasm"));
const api = new WebAssembly.Instance(mod).exports;
const result = api.main();
const trap = new DataView(api.memory.buffer).getUint32(api.__slime_trap_code.value,true);
console.log("wasm",result,trap);
if (result || trap) process.exit(1);
JS
stat -f %z target/wasm/field_output.wasm
```

All 50 checks and strict library Clippy passed. The incremental debug CLI rebuild took 16.46 seconds. VM, JIT, native and Wasm all returned zero with the expected selected value. Wasm reported no trap and occupied 3,064 bytes. The change adds no runtime storage. This addresses the Fuzzy KMP call pattern. No package acceptance is inferred.
