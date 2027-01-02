# Interpreter step counter

macOS arm64, rustc 1.100.1 and LLVM 23.1.8. At 4542c1da, the new
program failed E0211 on vm_steps while return_match ran. bbdd1294
exposes the VM's own step budget counter as an ordered read. JIT,
native and Wasm code execute no interpreter steps and report zero.
Shader and constant contexts cannot observe execution state.

```sh
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
cargo build --locked --offline -q -p slime-cli
export SLIME_BIN="$PWD/target/debug/slime"
python3 -B crates/slime-cli/tests/vm_steps.py
cargo test --offline --locked -p slime-mir -q --test v01_op_table --test vm_steps
cargo clippy -q --locked --offline --no-deps -p slime-check -p slime-hir -p slime-vm -p slime-lower -p slime-llvm -p slime-cranelift -p slime-mir --lib -- -D warnings
wc -c "$SLIME_BIN"
```

The VM returned 1 after three strictly increasing reads around a
32-iteration loop. JIT, native and Wasm returned 0 with no trap.
The argument control produced E0309. All eight MIR registry and
signature tests passed and scoped lint passed. The debug CLI grew
from 167291728 to 167291760 bytes. Timing, release size and the
translated Bitmap corpus remain separate checks.
