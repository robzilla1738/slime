# S04 · Suspended lock bodies on Cranelift

The 8e1c7b41 control without workers passed. A worker using a second lock inside a callback returned the right result but used zero continuations instead of one. At e6f6d149 the JIT follows the concrete callback in its suspension graph. It moves the borrowed allocation into the parent frame when the callback parks. The child keeps its own wait registration. Returning restores the data before releasing the ticket. A trap restores the data and poisons the lock with the original source information.

Darwin 27.3 arm64, Rust 1.100.1. The worker tests passed in 0.03 s. The one-worker case checks the callback return and zero fiber allocations. Two workers verify the first update reaches the next caller and reentry traps. Neither case retained frame bytes. Thirteen additional containment, lock, fallback and concurrency tests passed. Scoped strict Clippy passed. The development archive grew from 14,402,272 to 14,484,520 bytes.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo test --locked --offline -p slime-cranelift --test s04_lock_callback
cargo test --locked --offline -p slime-cranelift --test s04_lock_callback --test s04_direct_lock --test c04_jit_containment --test s04_review_aspen_jit_coro_adversarial --test t12b_concurrency_jit
cargo clippy --locked --offline -p slime-cranelift --lib --test s04_lock_callback --no-deps -- -D warnings
find target/debug -name 'libslime_cranelift*.rlib' -exec wc -c {} +
```

The test uses verified MIR. Lock contention depends on scheduling. Ordinary non-suspending callbacks, network waits and scope joins still run on fibers. Independent forced parking, cancellation, other engines, sanitizer, scale, cost and latency qualification remain open.
