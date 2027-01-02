# Observing dense collection capacity

The Blood LZ4 reader needs the allocated element count, including spare space. At 3816d7f6 the length control passed and capacity failed with E0310. Commit c2e96973 distinguishes default empty vectors (four slots per storage lowering) from explicit zero capacity, confirmed on VM, JIT and native. Commit 9b7f6ead exposes capacity in elements on vectors and in bytes on strings. The borrow is read-only. Allocator events and lengths are distinct from this observation. The MIR verifier rejects sparse table owners. After the exact operation inventory reported 36 instead of 35, 61748eac checks all 36 rvalues and 229 total operations plus positive and negative MIR cases.

macOS 27.3 arm64, Rust 1.100.1, Clang 23.1.8, Node 26 and Python 3.15.3.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo build --offline --locked -p slime-cli
SLIME_BIN="$PWD/target/debug/slime" python3 -B crates/slime-cli/tests/vec_capacity.py
cargo test --offline --locked -p slime-mir --test buffer_capacity --test v01_op_table --test review_v01_op_table_adversarial
cargo check --offline --locked --manifest-path crates/slime-wasm/Cargo.toml --target wasm32-unknown-unknown
cargo clippy --offline --locked --workspace --all-targets --keep-going -- -D warnings
wc -c target/debug/slime
```

The combined program returned zero on VM, JIT, native and Wasm with zero Wasm trap. Checks cover generic borrowing, reserve, clear, packed bytes, empty storage, strings and fixed-array rejection. All 13 MIR tests and wasm32 compilation passed. Workspace Clippy passed in 47.51 seconds. Debug CLI 166,471,904 bytes versus 166,451,744 at a629dcc1 (includes intervening changes). This feature alone does not implement LZ4 or raw spare-capacity writes. GPU support and qualification remain separate.
