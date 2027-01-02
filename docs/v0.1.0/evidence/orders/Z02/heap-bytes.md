# Requested allocation bytes for the Blood CBOR budget

Proof 46c7da12 failed with E0211 before 26c3b422. The existing event
observer still compiled. Inventory a993f003 preserves slot 59 and verifies
the new entry at 60. LLVM and Wasm 18e2c3b7, shared layout c740237d,
VM and replay 3ac5f5a5 and [JIT](jit-bytes.md) combined at c0d61b52.

On Darwin 27.3 arm64 with Rust 1.100.1 and LLVM 23, the commands below
passed. The counter accumulates successful requests in the execution
context. Replacing a backing store counts its full new request. Clearing
and freeing do not subtract bytes. Internal scheduler costs and worker
totals are excluded. This is separate from the live memory quota.
Snapshots lacking the optional HBY1 field resume at zero.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo test --offline --locked -p slime-mir --test heap_bytes --test heap_allocs --test v01_op_table
cargo test --offline --locked -p slime-llvm --lib recorded_heap
cargo test --offline --locked -p slime-replay --test heap_byte_state --test w04_snapshot_suite
cargo clippy --locked --offline --no-deps -p slime-vm -p slime-replay -p slime-llvm -p slime-mir -p slime-check -p slime-lower -p slime-hir --lib -- -D warnings
cargo build --locked --offline -p slime-cli
stat -f %z target/debug/slime
export SLIME_BIN="$PWD/target/debug/slime"
python3 -B - <<'PY'
from pathlib import Path
import runpy
check = runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
check.__globals__["PROGRAM"] = Path("crates/slime-mir/tests/heap_bytes.slime").read_text()
check()
PY
```

Nine MIR checks, two LLVM controls, ten snapshot checks and scoped Clippy
passed. VM, JIT, native and Wasm all returned zero on the 128 KiB input,
clear, growth and wide element cases. The debug CLI measured 166,714,976
bytes. Snapshot suite 3.16 s. Full CBOR translation, qualified performance,
independent review and platform checks remain open.
