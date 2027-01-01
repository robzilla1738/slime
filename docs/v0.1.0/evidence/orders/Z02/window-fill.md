# Fill a mutable subrange

Test `cf0061ca` reported E0405 on four direct range calls with compiler
`3fc6c340`. A full mutable slice was accepted. Change `e857325a`
checks the original backing place before creating a scoped exclusive
loan, invalidates outstanding views and rejects nested writes through
the same owner. Lowering evaluates the bounds from left to right before
evaluating the fill value once, even for an empty window. The existing
MIR loop writes Copy elements through that window.

On macOS 27.3.1 arm64 with Rust 1.100.1 and LLVM 23.1.8 the CLI rebuild
took 34.67 s. The debug binary occupied 167,438,096 bytes. The byte
window and 64-bit vector probe returned 0 on VM, JIT and native
(1.69, 72.54 and 367.78 ms including startup), and Wasm returned 0
without a trap. All nine fill permission checks, existing window
permissions and strict library lint passed. This does not extend other
mutating methods or provide a release timing or size comparison.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo build --offline --locked -p slime-cli
export SLIME_BIN="${CARGO_TARGET_DIR:-target}/debug/slime"
BOUT="${CARGO_TARGET_DIR:-target}/oracle"
mkdir -p "$BOUT"
file=crates/slime-lower/tests/window_fill.slime
for b in vm jit native;do "$SLIME_BIN" run "$file" --backend "$b" --no-record --json;done
"$SLIME_BIN" build "$file" --target wasm -o "$BOUT/wasm" >/dev/null && node -e 'const api=new WebAssembly.Instance(new WebAssembly.Module(require("fs").readFileSync(process.argv[1]))).exports;const r=api.main(),trap=new DataView(api.memory.buffer).getUint32(api.__slime_trap_code.value,true);console.log(r,trap);if(r||trap)process.exit(1)' "$BOUT/wasm/window_fill.wasm"
python3 -B crates/slime-lower/tests/window_fill_permissions.py
python3 -B crates/slime-lower/tests/window_permissions.py
cargo clippy --offline --locked -p slime-check -p slime-lower --lib -- -D warnings
wc -c "$SLIME_BIN"
```
