# Evaluation order exposed by Z01

The control at `717dabbe` passed. Six cases read the updated value in place
of the original. The error occurred before backend execution. MIR delayed
a place read until construction of the result, after an intervening mutation.
At `a8c9fd89` earlier values are captured before possibly effectful operands.
Constants, plain temporary results and pure tails need no extra copy.

On Darwin 27.3 arm64 with Rust 1.100.1 and LLVM 23, run from the repository
root with LLVM on PATH.

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked -p slime-cli --test operand_order
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked -p slime-lower --test aggregate_drop
target/debug/slime test crates/slime-cli/tests/operand_order/values.slime --backend jit --no-record
target/debug/slime run crates/slime-cli/tests/operand_order/values.slime --backend vm --no-record --json
target/debug/slime run crates/slime-cli/tests/operand_order/values.slime --backend jit --no-record --json
target/debug/slime run crates/slime-cli/tests/operand_order/values.slime --backend native --no-record --json
```

All seven language cases passed on VM and JIT. The combined main returned
zero on VM, JIT and native. The 12 aggregate drop cases passed. The JIT
test took 49.67 ms including compilation. The source change adds 18 net
lines in lowering. Release size, performance, Wasm and GPU remain unqualified.
This evidence is separate from the frozen Q10 snapshot.
