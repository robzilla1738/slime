# Allocation snapshots for migrated runtime budgets

The Blood color corpus contains budgets that apply to the path actually taken, including an allowed single allocation and rejection paths where even one allocation is forbidden. A static ban on every allocator in the function's call graph rejects both programs.

Proof 408f08eb established that the ordinary user function control succeeded and the builtin probe failed with E0211 on db2fadbc. Implementation dd57a17e adds the zero-argument u64 snapshot. Inventory commit 41b2265a checks invalid signatures and accounts for all 60 intrinsics and 228 operations. The previous exact inventory asserted 59 and 227. The existing native recorder fixture passes the new counter configuration argument and retains its assertions.

On macOS 27.3 arm64 with Rust 1.100.1, Python 3.15.3 and LLVM 23.1.8, run from this tree with the locked dependencies present.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo build --locked --offline -p slime-cli
time SLIME_BIN="$PWD/target/debug/slime" python3 -B crates/slime-cli/tests/heap_allocs.py
cargo test --offline --locked -p slime-mir --test heap_allocs --test v01_op_table --test review_v01_op_table_adversarial
cargo test --offline --locked -p slime-llvm --lib recorded_heap
cargo clippy --offline --locked --lib -p slime-lower -p slime-llvm -p slime-mir -p slime-check -p slime-cranelift -p slime-vm -p slime-hir -- -D warnings
wc -c target/debug/slime
```

The driver passed in 0.82 seconds. VM, JIT, native and Wasm each observed no allocation on the empty path, exactly one growth for a batch of 17 pushes, a second event for another reserve and no extra event on reuse. Wasm reported trap code zero. User shadowing and wrong arity controls passed. All 13 MIR tests, two recorder tests and focused strict Clippy passed. The debug CLI went from 166,450,672 to 166,451,744 bytes. This is build-size context, not release qualification.

VM and JIT expose their existing execution counters. LLVM instruments successful Slime allocator requests only in observing modules. The native module counter uses monotonic atomic operations. Wasm counts successful free-list reuse and fresh requests once each. This measures Slime heap activity, excluding foreign malloc calls, internal runtime bookkeeping and host imports. The result is scoped to the backend execution context, not isolated per cooperative task. Engine-specific representations such as column stores can consume different numbers of allocations. Concurrent task attribution, GPU support and whole-corpus budgets are outside this proof. Shader and compile-time observations are rejected.

## Catalog follow-up

At 4afcb27c the specification check reports one missing diagnostic,
`E_BAD_INTRINSIC`. The existing signature test proves that the verifier
rejects an extra parameter and a u32 result. The expected help entry
must identify the `mir/verify` phase and the required `() -> u64`
signature for heap snapshots. The adjacent `E_BAD_GLOBAL` catalog entry
serves as a control.

```sh
python3 -B tools/spec_facts.py --check
grep -F 'code: "E_BAD_GLOBAL"' crates/slime-diagnostics/src/explain.rs
```

At 5aa71a06, regeneration and verification succeeded with 275 diagnostic
entries. All nine specification tests passed in 1.74 s. The rebuilt debug
CLI returns the new entry in both lookup and listing modes. The generated
diagnostics page grew from 61,250 to 61,503 bytes. Machine and toolchain
match the observation run above. No verifier, warning or test changed.

```sh
python3 -B tools/spec_facts.py --write
python3 -B tools/spec_facts.py --check
python3 -B -m unittest tools/tests/test_spec_facts.py
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4 cargo build --locked --offline -p slime-cli
target/debug/slime explain E_BAD_INTRINSIC --json
target/debug/slime explain --list --json | python3 -c 'import sys,json; assert any(e["code"] == "E_BAD_INTRINSIC" for e in json.load(sys.stdin)["errors"])'
wc -c docs/spec/generated/diagnostics.md
```
