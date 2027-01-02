# Parallel fork execution for plain snapshots

Environment was macOS 27.3 arm64, LLVM 23.1.8, Node 26 and Rust 1.100.1. These are focused implementation checks.

At `48ba743e` the numerical outputs were correct but zero of three expressions dispatched workers. A zero-count call also exposed an imbalance. At `1293a240` VM and JIT both observed one allocation, two frees and two drops for an empty and a reserved vector together. At `c68c4dc4` a zero-capacity owner still contributes to the drop count and owner trace, while only a backed owner reports a storage free. The original value check passed on all four engines before worker lowering.

At `ece015cb` plain snapshots and captures with independently writable results use the verified parallel reduction ABI. An initialized vector is lent to the workers as a fixed-length slice. Each iteration creates a private world, applies the change, then writes its own output index. Neither the initial snapshot nor the scheduler index is exposed for mutation. The output order does not depend on the worker order.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo test --offline --locked -p slime-lower --test empty_collection_accounting --test collections --test borrow_cleanup
cargo test --locked --offline -p slime-lower --test forks_parallel --test w03_forks_syntax --test s07_par_disjoint_writes --test empty_collection_accounting
cargo clippy --locked --offline -p slime-lower --lib --test forks_parallel --test empty_collection_accounting -- -D warnings
find target/debug -name 'libslime_lower-*.rlib' -exec stat -f '%z %N' {} \;
```

Passed 15 collection and cleanup cases and 10 worker and accounting cases, with one accounting case common to both. Three expressions now have disjoint-write worker metadata. The harness checked all 4,099 worlds, projection endpoints separated by 2,050 indices, and empty output on VM, JIT with memory verification, native LLVM including ASan and UBSan, and Wasm32. The fork tests took 2.96 seconds. Strict Clippy passed. The development lowering archive was 23,057,784 bytes.

This uses the existing backend-specific worker implementation. It does not assert simultaneous execution on every backend. Vector initialization remains linear. Owned result types, borrowed captures and shapes lacking a safe initialization still use the ordered serial path. General GPU compilation, column layout across arbitrary programs, replay extraction, speedup and qualified binary comparisons remain open.
