# Compact dense sequence headers

On macOS arm64, Rust 1.100.1 and LLVM 23.1.8, control d36aba55
preserved nested enum, string and packed child lifetimes on all four
engines. Its allocation test failed on the original layout. Two vector
headers per row and a separate u32 column for 1,024 rows requested
148 KiB on VM, JIT and native. The pinned Bitmap decoder requires
strictly less than 128 KiB. Control 01208eb0 also showed that the
verifier accepted a slot lookup on a dense buffer without a slot map.

At 43f50277 a dense header contains the pointer, length, capacity,
table ID and secret wipe flag. This is 24 bytes on native and 20 on
Wasm32. Ordinary generational tables keep their 72 and 48 byte
descriptors. The recursive drop queue widens only its detached work item.
Buffer reservation still occurs immediately. Counts use the same layout
as storage, including inside records and enum payloads.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
set -e
cargo test --offline --locked -q -p slime-mir --test dense_identity --test table_metrics --test buffer_capacity
cargo test --offline --locked -q -p slime-llvm --test dense_buffer_layout --test t07_dwarf_composites
cargo test --offline --locked -q -p slime-lower --test d05_secret_wipe_holes buffer_retain_mut_wipes_discarded_tail_slots_with_plain_control
cargo clippy --offline --locked -q -p slime-mir -p slime-llvm -p slime-cranelift --no-deps --lib -- -D warnings
cargo build --offline --locked -q -p slime-cli
export SLIME_BIN="$CARGO_TARGET_DIR/debug/slime"
SLIME_BIN="${SLIME_BIN}" python3 -B - <<'PY'
from pathlib import Path
import runpy
check = runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
for name in ["dense_children","dense_budget"]:
    check.__globals__["PROGRAM"] = Path(f"crates/slime-lower/tests/{name}.slime").read_text()
    check()
PY
wc -c "$SLIME_BIN"
cargo test --offline --locked -q -p slime-cli --test l03_recursive_structures -- deep_mutual_recursion_and_vec_tree_drop_native_and_jit native_recursive_drop_uses_iterative_scc_worklist_ir control_table_stale_and_wrong_table_rejected_safely round2_table_remove_non_copy_row_no_uaf
cargo test --offline --locked -q -p slime-llvm --test l11_alloc_and_zst --test l11_review_alloc_adversarial 
cargo test --offline --locked -q -p slime-lower --test d05_secret_wipe_holes enum_secret_payloads_mark_and_wipe_buffers_with_plain_control 
```

Both programs returned zero on VM, JIT, native and Wasm. The 1,024-row
case requests 52 KiB on VM, JIT and native and 44 KiB on Wasm32. It
requires both original capacities and exactly two allocations, unchanged
after filling every slot. Three MIR controls, both physical layout and
debug metadata checks, four lifetime and generational tests, nine
allocation checks and both targeted secret wipe cases passed. Strict
scoped lint passed. The debug CLI grew from 167,296,896 to 167,314,080
bytes. The original Bitmap JIT probe passed all 26 tests in 56.89 s
including compilation with the compact header. The Z02 reader proof
records the full corpus command. Rebuild dependent native objects
together after this private layout change. Release performance and
cross-platform qualification remain open.
