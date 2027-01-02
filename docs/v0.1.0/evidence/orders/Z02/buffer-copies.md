# Owned buffer copy counts

At 4131972e the counter failed E0211. Empty and nested vectors are checked
against independent expected counts. At 0cae8474, separate construction
sites mark structural buffer clones, keeping element layouts and canonical
handle types. Construction, reserve, moves and zero-length clones do not
charge. Nonempty nested clones charge once per destination buffer, not
per element. This measures actual Slime copies. Blood can defer copying
until a write, so compare source budgets separately.

On macOS arm64 with rustc 1.100.1, LLVM 23.1.8 and Python 3.15.3.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo build -q --locked --offline -p slime-cli
export SLIME_BIN="$PWD/target/debug/slime"
python3 -B - <<'PY'
from pathlib import Path
import runpy
check = runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
check.__globals__["PROGRAM"] = Path("crates/slime-cli/tests/buffer_copies.slime").read_text()
check()
PY
cargo test --locked --offline -q -p slime-mir --test v01_op_table --test buffer_copies -p slime-replay --test heap_byte_state --test buffer_copy_state -p slime-lower --test row_owners --test scoped_collections
cargo clippy -q --offline --locked --no-deps -p slime-mir -p slime-check -p slime-cli -p slime-lower -p slime-vm -p slime-replay -p slime-llvm -p slime-cranelift --lib --bins -- -D warnings
wc -c "$SLIME_BIN"
```

VM, JIT, native and Wasm each returned zero. The counter advanced by
zero for moving and empty cloning, one for a single clone and two more
for a nested clone. All 22 focused Rust checks passed including legacy
and nonzero snapshot round trips. Scoped Clippy passed. Debug CLI
167114656 bytes. Release size and timing remain open.
