# Built-in receivers and trait calls

Probe `2e369bb8` passed the existing generic bound and wrong-element
controls at `0f6b9d5d`. Three direct calls failed with E0310. Probe
`0ee91787` also covered extra type arguments and an immutable owner.
The nested mutation oracle in `e30e0d97` uses the existing bounded call
as a control. The second write in a statement block reaches MIR and
reports E_ALIAS_CONFLICT.

Change `16bd0ae4` checks direct calls after intrinsic and inherent
lookup. It resolves the whole concrete receiver against explicit
implementations, including generic receiver implementations, and
rejects ambiguity. The selected trait also directs MIR lowering. The
existing generic call keeps its explicit bound even when that method
is named len and the concrete vector provides its own length. This
change does not add direct inference of trait type arguments or
default method bodies on built-in types.

On arm64 macOS 27.3.1 with Rust 1.100.1 and LLVM 23.1.8 the debug
rebuild took 19.88 s and occupied 179,440,800 bytes. The result was
zero in VM, JIT, native and Wasm with no trap. VM, JIT and native
reported 0.369, 31.686 and 369.008 ms. Twelve additional checks passed
including both mutable alias controls, ambiguity and owner permissions.
Strict lint passed. Release timing and size qualification remain open.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo build --locked --offline -p slime-cli
export SLIME_BIN="${CARGO_TARGET_DIR:-target}/debug/slime"
BOUT="${CARGO_TARGET_DIR:-target}/oracle"
mkdir -p "$BOUT"
file=crates/slime-lower/tests/vec_trait_direct.slime
for b in vm jit native;do "$SLIME_BIN" run "$file" --backend "$b" --no-record --json;done
"$SLIME_BIN" build "$file" --target wasm -o "$BOUT/wasm" >/dev/null && node -e 'const api=new WebAssembly.Instance(new WebAssembly.Module(require("fs").readFileSync(process.argv[1]))).exports;const r=api.main(),trap=new DataView(api.memory.buffer).getUint32(api.__slime_trap_code.value,true);console.log(r,trap);if(r||trap)process.exit(1)' "$BOUT/wasm/vec_trait_direct.wasm"
python3 -B crates/slime-lower/tests/vec_trait_direct.py
cargo clippy --offline --locked --no-deps -q -p slime-lower -p slime-check --lib -- -D warnings
wc -c "$SLIME_BIN"
```
