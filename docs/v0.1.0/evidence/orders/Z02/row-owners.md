# Owned rows and independent snapshots

On macOS arm64, rustc 1.100.1 and LLVM 23.1.8. Starting from 375ed00b,
a nested row read could release the source's buffers. The first example
returned success on the VM but failed natively. The VM released only 2 of
11 allocations on rejected insertion and 3 of 4 on replacement.

Changes a7b08f2a and 2bcce4af read through a descriptor and materialize
independent buffers, including recursive vectors. fa772f82 and 4b640893
destroy rejected and superseded values while keeping the live row intact.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo test -q --locked --offline -p slime-lower --test row_owners --test empty_collection_accounting --test aggregate_drop && cargo build -q --locked --offline -p slime-cli || exit 1
export SLIME_BIN="$PWD/target/debug/slime"
python3 -B - <<'PY'
from pathlib import Path
import runpy
check = runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
for name in ("row_snapshot", "recursive_snapshot", "row_rejected", "row_set"):
    check.__globals__["PROGRAM"] = Path(f"crates/slime-lower/tests/{name}.slime").read_text()
    check()
PY
wc -c "$SLIME_BIN"
cargo clippy -q --locked --offline --no-deps -p slime-lower -p slime-mir -p slime-vm -p slime-cranelift -p slime-llvm --lib -- -D warnings
python3 -B crates/slime-lower/tests/table_api.py
```

All four examples returned zero on VM, JIT, native and Wasm. The three
ownership tests balanced VM allocations, including 11/11 and 4/4.
Thirteen related tests and eight table API cases passed. The API suite
took 7.06 seconds. The final debug CLI measured 167170400 bytes.
Scoped library Clippy passed. No release size or timing qualification.

Ownership shapes without a safe snapshot implementation are diagnosed
instead of shallow copied. General resource, custom drop and nested table
support and allocation accounting on compiled engines need separate proof.
