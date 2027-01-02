# Static calls on a generic trait bound

At a4d79c18, the d3e2706f control exposed E0301 on a bound with a slice of Self and a separate result parameter. Substituting the caller type for Self and then applying the trait argument at slot zero could rewrite both types. The checker now resolves both slots together for instance and associated methods. Static calls select a checked implementation even on scalar types and pass only explicit arguments. Fix 8a432995, tested on 5a09435f with package providers.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=3
export SLIME_BIN="$PWD/target/debug/slime" BOUT="$PWD/target/oracle"
mkdir -p "$BOUT"
cargo build --locked --offline -p slime-cli
python3 -B crates/slime-lower/tests/vec_trait_direct.py
cargo test --offline --locked -q -p slime-lower --test trait_generics
file=crates/slime-lower/tests/static_bound.slime
for b in vm jit native;do "$SLIME_BIN" run "$file" --backend "$b" --no-record --json|cut -c1-400;done
"$SLIME_BIN" build "$file" --target wasm -o "$BOUT/wasm" >/dev/null && node -e 'const api=new WebAssembly.Instance(new WebAssembly.Module(require("fs").readFileSync(process.argv[1]))).exports;const r=api.main(),trap=new DataView(api.memory.buffer).getUint32(api.__slime_trap_code.value,true);console.log(r,trap);if(r||trap)process.exit(1)' "$BOUT/wasm/static_bound.wasm"
python3 -B crates/slime-lower/tests/static_bound.py
cargo clippy --offline --locked --no-deps -q -p slime-lower -p slime-check --lib -- -D warnings
```

The i32 implementations return distinct u64 and bool answers. A named type uses a third implementation. The VM, JIT, native and Wasm entry points returned zero with no trap. The checker accepted two valid calls, rejected the wrong slice, argument and result with E0301, and passed direct method controls. Both existing trait tests and strict lint passed. The linked Blood associated-projection fixture passed separately on jan-port23. On macOS 27.3.1 arm64, Rust 1.100.1 and Node 26.15.1, the warm debug build took 17.81 s and measured 179,584,624 bytes. Release costs and the full translated K-means package are separate checks.
