# Compact JIT tasks with discard and cancellation hooks

The S04 compact coroutine planner excluded workers solely because their
`TaskSpawn` had a `discard` hook. Static `TaskScopeRun` children with
`on_cancel` were also excluded. This sent otherwise pollable children to OS
fibers. The focused control had 12 compact tasks and zero fibers, while the
same workers with hooks had four compact parents and eight fiber children.

The failing control and hooked fixture are in `39868d9d` and `8338bb0d`.
The planner and dispatch fix is `1b550903`; route assertions and a separate
unsupported indirect-select worker with a discard hook are in `c3d1c02d`.
The test addition `0aa8335e` distinguishes `discard` on a queued child from
`on_cancel` on an already started child. It uses a running limit, so both
children are registered before one fails. Both callback types run exactly
once. Static scope cancellation also runs each hook once.

Darwin 27.3 arm64; Rust 1.100.1; LLVM 23.1.8. Verification used a local
development build. Commands were run from the repository root:

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm@23/bin:/opt/homebrew/opt/lld@23/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo test --offline --locked -p slime-cranelift --test s04_discard --test s04_nested --test s04_review_aspen_jit_coro_adversarial --test s04_lock_callback --test s04_review_january_reacquire -- --test-threads=1
cargo clippy --offline --locked -p slime-cranelift --lib --test s04_discard --test s04_review_aspen_jit_coro_adversarial --no-deps -- -D warnings
bash tools/check_docs_codeblocks.sh
git diff --check
find target/debug -name 'libslime_cranelift*.rlib' -exec wc -c {} +
```

All 14 focused tests passed in 2.3 seconds on the warm build. Scoped Clippy
had zero warnings. The docs check verified 106 Slime code blocks. Dynamic
and static hooked runs each dispatched 12 compact
tasks and zero fibers and left zero live coroutine frame bytes. The dynamic
failure run dispatched three compact tasks, printed one `discard` marker and
one `on_cancel` marker, and balanced allocations and frees. The static
failure run dispatched three compact tasks, printed two `on_cancel` markers,
and balanced allocations and frees. The existing mixed-route test passed with
three compact and one fiber task when the indirect-select worker had a
discard hook; its `--jit-verify` control still used four fibers. Exact task
result and memory assertions remain in that test.

The development archive was 14,826,432 bytes in this worktree. The prior
14,524,648-byte figure in `nested.md` was built from another base and cannot
serve as a qualified size comparison. No production cleanup path changed:
the existing finalizer chooses `discard` for an unstarted child and
`on_cancel` for a started canceled child. Dynamic network waits and full
S04 scale/sanitizer qualification remain open; this change is JIT-specific
and does not alter VM or native lowering.
