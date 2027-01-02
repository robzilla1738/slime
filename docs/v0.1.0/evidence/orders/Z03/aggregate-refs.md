# References inside aggregates

Darwin 27.3 arm64, Rust 1.100.1, LLVM 23.1.8, Node for wasm32.
On 97dfcc8d the direct vector borrow passed but reading through a tuple
stopped the VM with `unexpected Deref in eval_steps`. At 0ce7b77c the reference resolver
now follows each indirection at the actual projected field or element, preserving
the owner, row slot and slice offset. Arrays use two different strings in
reverse order so an incorrect index cannot give the expected result.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo test -q --offline --locked -p slime-lower --test aggregate_refs --test view_cursor --test m02_window_fields --test r04_sort_reborrows -- --test-threads=1
cargo clippy --offline --locked -q -p slime-vm --lib --no-deps -- -D warnings
cargo build -q --offline --locked -p slime-cli
```

Ten tests passed, including direct and projected reads on VM, JIT, native and
Wasm. The aggregate test binary took 4.03 seconds. Strict VM lint passed.
The combined debug CLI is 179,382,576 bytes. Optimized cost, the full
bootstrap and platform qualification remain separate checks.
