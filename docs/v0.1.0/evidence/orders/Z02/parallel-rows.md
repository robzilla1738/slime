# Per-row updates in parallel workers

The K-means port needs a mutable loan of a row containing an owned
vector. At 7079d5aa all four negative controls passed and the positive
case failed with E0421. At 76ed88fd the checker applies the existing direct-index
proof to explicit mutable arguments. Its second pass checks every other
access to those buffers. Lowering passes the same mutable slice capture
as a direct write. 97b98702 links the task runtime for the native ASan leg.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo test -q --offline --locked -p slime-lower --test par_row_calls -- --test-threads=1
cargo build --offline --locked -q -p slime-cli
wc -c target/debug/slime
cargo test --offline --locked -q -p slime-lower --test s07_par_disjoint_writes -- --test-threads=1
cargo clippy -q --offline --locked --no-deps -p slime-lower -p slime-check --lib --test par_row_calls -- -D warnings
```

Apple silicon macOS 27.3, Rust 1.100.1, LLVM 23.1.8. Two new tests
passed in 4.82 s with repeated updates in VM, JIT, native and Wasm.
Five existing S07 controls passed in 12.93 s. Strict scoped lint passed.
Debug CLI size was 179,383,280 bytes. This does not prove speedup,
cross-platform scheduling or completion of the K-means translation.
