# Compact tasks with leaf lock callbacks

Darwin 27.3 arm64, Rust 1.100.1. In b39b8e59 twelve workers with
non-suspending callbacks all used fibers. Three controls passed.
Implementation fcfd26b0 gives the callback an entry in the frame
graph because the enclosing ticket acquisition can suspend. The usual
disqualification pass still excludes unsupported transitive calls.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo test --locked --offline -p slime-cranelift --test s04_lock_callback
cargo test --locked --offline -p slime-cranelift --test s04_lock_callback --test s04_direct_lock --test c04_jit_containment --test s04_review_aspen_jit_coro_adversarial --test t12b_concurrency_jit
cargo clippy --locked --offline -p slime-cranelift --lib --test s04_lock_callback --no-deps -- -D warnings
find target/debug -name 'libslime_cranelift*.rlib' -exec wc -c {} +
```

The twelve-root proof now requires twelve compact entries, zero fibers,
zero live frame bytes and equal allocations and frees. The old mixed
test expected the lock worker to require a fiber. After the change it
reported two compact workers instead of one and the same output, 167.
An isolated test change requires exactly two compact workers and two
fibers there, retains the one/three combination with an additional
discard hook, and keeps the original four-fiber memory verification.
All 17 focused tests passed in 0.53 s combined. Scoped lint passed.
Development archive 14499272 to 14513616 bytes. Nested scope and Net
waits, other engines and scale qualification remain open.
