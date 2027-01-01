# Nested JIT task scopes

At 18663954 the no-parent control passed. The six-parent cases returned
success with zero compact roots out of 18. Implementation ef8f23ba
retains the current dispatch table for nested work, parks on full scope
admission and preserves the child scope identifier across join retries.
Static child creation runs once. Both paths register under the same
mutex as child completion and drain the scope before finalization.

Darwin 27.3 arm64, Rust 1.100.1.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo test --offline --locked -p slime-cranelift --test s04_nested
cargo test --offline --locked -p slime-cranelift --test s04_nested --test s04_jit_heap_frames --test s04_review_aspen_jit_coro_adversarial --test t12b_concurrency_jit --test c04_jit_containment --test s04_lock_callback
cargo clippy --offline --locked -p slime-cranelift --lib --test s04_nested --no-deps -- -D warnings
find target/debug -name 'libslime_cranelift*.rlib' -exec wc -c {} +
```

Both dynamic one-slot admission and static joins used 18 compact roots,
zero fibers and zero retained frame bytes. A failing child returned 17
through both kinds of parent with balanced allocations. All 22 tests
passed, 0.68 s combined after a 5.07 s build. Scoped Clippy passed.
Development archive 14513616 to 14524648 bytes. Custom discard paths,
network suspension, other engines, sanitizer and scale proof remain open.
