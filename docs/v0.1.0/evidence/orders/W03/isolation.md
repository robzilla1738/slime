# Isolating the input to each fork

At `33134ecd` the checker accepted a counter increment in the parent, even though each step should execute from the same snapshot. The read-only control passed. The separate counter probe in the January Q10 audit returned 441 on both VM and JIT.

At `b1ab59a3` the checker tracks the lexical boundary of the innermost step. Writes, moves and in-place method calls use the resolved place and backing storage checks. Captured interior mutability and control flow that would exit the parent are rejected. World updates, shadowing, other step-local writes and read-only inputs remain valid.

macOS 27.3 arm64 with Rust and Cargo 1.100.1 and Clang 23.1.8.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo test --locked --offline -p slime-check --test fork_isolation --test s01_task_semantics
cargo test --locked --offline -p slime-lower --test w03_forks_syntax
cargo clippy --locked --offline -p slime-check --lib --test fork_isolation -- -D warnings
find target/debug -name 'libslime_check*.rlib' -exec stat -f '%z %N' {} \;
```

The three isolation groups, four existing scoped-task tests and two VM/JIT syntax tests passed. The scoped task matrix took 0.30 seconds and the VM/JIT proof took 0.03 seconds. Strict Clippy passed. Local checker development archives in these target configurations measured 20,692,584 and 20,684,312 bytes. These are separate Cargo configurations and give no qualified size comparison.

The syntax still lowers to a serial loop. Connecting parallel execution of arbitrary language-level steps and measuring the 10,000-world GPU target remain open. No acceptance or release is claimed.
