# S04 · Direct FIFO lock acquisition

The control at 115008d6 passed without waiters. The 32-worker case joined but created zero of the expected 32 compact continuations. The JIT now parks direct acquire calls on the existing fair ticket queue. Wait graph cleanup removes cancelled tickets. The host retains held-lock state across other suspensions and records poison failures through the same path as synchronous acquisition.

Darwin 27.3 arm64, Rust 1.100.1. Run the first test on 115008d6 for the baseline.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo test --locked --offline -p slime-cranelift --test s04_direct_lock
cargo test --locked --offline -p slime-cranelift --test s04_direct_lock --test c04_jit_containment --test c04_review_jit_adversarial --test s04_review_aspen_jit_coro_adversarial
cargo clippy --locked --offline -p slime-cranelift --lib --test s04_direct_lock --no-deps -- -D warnings
find target/debug -name 'libslime_cranelift*.rlib' -exec wc -c {} +
```

All twelve tests and strict scoped Clippy passed. Two worker tests took 0.07 s. The 32 children used 32 heap continuations and zero fibers, with zero retained frame bytes after join. The development archive grew from 14,374,512 to 14,402,272 bytes. The comparison is diagnostic only.

This change covers direct LockAcquire and LockRelease MIR. Source LockWith callbacks can themselves suspend and retain the borrowed lock value. That path still uses fibers, as do network waits and scope joins. Cross-engine, scale and latency qualification remain open.
