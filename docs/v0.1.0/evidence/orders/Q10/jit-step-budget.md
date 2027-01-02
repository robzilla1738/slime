# Explicit test step limits in JIT runs

At 67d252a5 the same three tests reported two passes and one expected
failure on the VM but three passes with either parallel JIT or the shadow
verifier. The five-step test called the same loop as the passing controls.

At 20c630e8 all three runs enforce the five-step limit, allow the 50,000-step
test to finish and honor zero as unlimited. Verdict storage has distinct
new JIT namespaces. Compiled functions only emit charges when the module
contains a nonzero test annotation. Each executed MIR statement and
terminator consumes one unit across a test instance and its workers.
This does not change the VM-only command-line override or provide native
executable limits. Exact instruction totals can differ across lowered
programs. Blood budget translation still needs separate proof.

Apple silicon, macOS 27.3, Rust 1.100.1, LLVM 23.1.8, Python 3.15.3.
The focused test ran in 2.31 s including isolated verdict directories.
The local debug CLI measured 167,173,200 bytes. Release timing and size
comparisons remain in qualification.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo build -q --locked --offline -p slime-cli
export SLIME_BIN="${CARGO_TARGET_DIR:-target}/debug/slime"
python3 -B crates/slime-cli/tests/jit_step_budget.py
cargo clippy --locked --offline -q -p slime-cli -p slime-cranelift --lib --bins -- -D warnings
wc -c "$SLIME_BIN"
```
