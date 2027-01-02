# Binary64 operations for the Blood reader

The color conversion corpus requires scalar fused multiply-add and cube root. The seed reported E0211 on the probes at 02d7483e. The existing three standard math test blocks still serve as controls. Reference driver 80f270dd supplies 65 inputs including subnormals, exact cancellation, a product outside the normal range, infinities, NaNs and signed zero.

On macOS 27.3 arm64, Rust 1.100.1, Python 3.15.3 and LLVM 23.1.8, build the CLI to embed the library. Python 3.13 or newer supplies math.fma. Python Decimal at precision 100 provides independent cube-root answers.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo build --locked --offline -p slime-cli
target/debug/slime test std/math.slime --no-record --backend vm
target/debug/slime test std/math.slime --no-record --backend jit
SLIME_BIN="$PWD/target/debug/slime" python3 -B crates/slime-stdlib/tests/test_scalar64.py
wc -c std/math.slime
```

The scalar functions round explicitly with integer arithmetic. Cube root compares the exact midpoint cube. Fused multiply-add preserves the product and rounds once after combining signs. All five library tests passed on both backends. The driver compared 130 bit patterns per engine on VM, JIT, native and Wasm and read the Wasm trap code from linear memory. All passed in 10.60 seconds using the debug CLI. Source grew from 5,031 bytes including the two new probes to 10,249 bytes. This is scalar host and Wasm behavior. Shader builtins, hardware performance qualification, full numeric sweeps and full Blood project parity are outside this proof.

Implementation commit cebeb79b.
