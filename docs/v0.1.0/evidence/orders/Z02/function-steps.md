# Function execution limits

At d763fa91 the parser accepted a steps metric but ordinary functions
ran past the bound on the VM and both JIT configurations. At 7447518b
`@budget(steps <= N)` uses the exact unsigned integer bound. Calls
consume one step per executed MIR statement and terminator, including
nested invocations. Zero forbids the first step. Test-only `@max_steps`
retains its distinct zero convention. Optimized MIR can have different
instruction totals from a source interpreter.

The CLI controls cover recursion, a zero-step function, a call into
a longer loop and 100 fresh invocations. A separate optimized native
and Wasm run confirms that the inner limit cannot reset an outer
one. Repeated successful returns restore the parent on VM, JIT,
ASan/UBSan native, optimized native and Wasm.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo build --locked --offline -q -p slime-cli
export SLIME_BIN="${CARGO_TARGET_DIR:-target}/debug/slime"
python3 -B crates/slime-cli/tests/function_steps.py
python3 -B crates/slime-cli/tests/jit_step_budget.py
python3 -B crates/slime-cli/tests/review_worker_limits.py "$SLIME_BIN"
cargo test --locked --offline -q -p slime-lower --test function_limits
cargo clippy --offline --locked -q -p slime-lower --test function_limits -p slime-cli --bins -p slime-cranelift --lib -- -D warnings
wc -c "$SLIME_BIN"
```

Apple arm64 Darwin 27.3, LLVM 23.1.8, Rust 1.100.1 and Python 3.15.3.
CLI cases 0.20 s, LLVM cases 1.42 s, intermediate debug CLI 167,210,256
bytes. Release costs remain open. This slice targets synchronous functions.
Worker pool accounting across native threads, VM task interleaving,
coroutine resumes and Wasm instance reuse after traps still require
separate coverage. Do not count all Blood budget obligations as closed.
