# Rust reference for narrow parallel reductions

Proof 0f2ba2a5 showed an i8 sum of 127 and 2 returned 129 while the
i32 control correctly returned 129. The MIR carrier was i32 in both
cases. Change 54cd2e0c projects the result back to its declared width
once, after the final wrapping addition. Modulo 2^8 and 2^16 commute
with summation modulo 2^32.

That exposed an independent native failure when reading u16 through
a slice. The generated leaf advanced by four bytes per element. Further
control ec50b4c8 exercises an interior window and disjoint output bytes.
Change 6868621f keeps packed shape metadata on the view, the synthetic
worker environment field and the reconstructed local.

On macOS 27.3.1 arm64 with Rust 1.100.1 and Clang 23.1.8:

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
time cargo test --locked --offline -p slime-lower --test reduction_width --test fork_packed -- --test-threads=1
time cargo clippy --locked --offline -p slime-lower --lib --test reduction_width --no-deps -- -D warnings
wc -c crates/slime-lower/src/conc/{env,par}.rs
```

All four tests passed in 23.26 s including build. The fixtures ran on VM,
Cranelift JIT, native LLVM with ASan and UBSan, optimized native LLVM and
Wasm32. Strict focused Clippy passed in 8.64 s. Signed and unsigned byte
and word sums now match independent answers for array, slice and range
inputs. The two lowering files grew from 44,239 to 45,776 bytes. The
generated code normalizes only narrow sums. This checks the reference
compiler on this host, leaving self-hosted execution, cross-host coverage
and release performance qualification separate.
