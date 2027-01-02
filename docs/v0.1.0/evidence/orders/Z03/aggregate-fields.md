# Borrowed aggregate fields

A vector item loan stored inside an array and tuple failed MIR verification when projecting a struct field, even though direct loan projection passed. The test distinguishes the two rows by value and label length. The lowering path now inserts dereference projections before each nested field or index when the current type is a reference. It retains the final reference for consumers that need the loan itself.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo test -q --offline --locked -p slime-lower --test aggregate_fields -- --test-threads=1
cargo test -q --offline --locked -p slime-lower --test aggregate_refs --test aggregate_fields --test r04_disjoint_collections --test m02_window_fields -- --test-threads=1
cargo clippy -q --offline --locked -p slime-lower --lib --test aggregate_fields --no-deps -- -D warnings
```

On macOS arm64 with Rust 1.100.1 and LLVM 23.1.8, the direct control passed and the nested test failed with E_TYPE_MISMATCH before the change. Both passed on VM, JIT, native and Wasm afterward in 3.31 seconds. The focused neighboring suite and strict lint passed. Cross-platform qualification and optimized size remain open.
