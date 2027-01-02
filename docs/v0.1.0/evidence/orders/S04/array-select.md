# S04 · JIT select continuations

At 3669247e the open-channel timeout returned the right status but spawned zero coroutines instead of one. The scalar-pointer control used one fiber as expected. At 590c80fd the immutable array emitted by source selection supplies a capacity bound to the JIT helper. It checks this before reading, retains channel handles instead of a borrowed pointer and cancels timer and watcher subscriptions on drop. Fibers, blocking callers and continuations now share readiness, rotation and cancellation rules.

macOS 27.3 arm64, Rust 1.100.1. Run the first two test commands at 3669247e and the full group at 590c80fd.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo test --locked --offline -p slime-cranelift --test s04_jit_heap_frames non_pollable_select
cargo test --locked --offline -p slime-cranelift --test s04_array_select
cargo test --locked --offline -p slime-cranelift --test s04_jit_heap_frames --test s04_review_aspen_jit_coro_adversarial
cargo clippy --offline --locked -p slime-cranelift --lib --test s04_array_select --no-deps -- -D warnings
find target/debug -name 'libslime_cranelift*.rlib' -exec wc -c {} +
```

Both array cases passed in 0.25 s, including the 250 ms timeout. The closed second arm retained its original index with a disabled first arm. Each task used one coroutine, zero fibers and retained zero live frame bytes after join. The seven existing controls passed including the 10,000-task channel test, mixed fiber paths and verification mode. Strict scoped Clippy passed. The development archive was 14,374,512 bytes. This is not a qualified size comparison.

Unbounded scalar pointers, lock waits, network waits, scope joins, other backends and the million-task and latency targets still need work. No performance exemption or acceptance is requested.
