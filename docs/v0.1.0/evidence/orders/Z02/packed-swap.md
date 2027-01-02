# Native exchange of packed elements

Proof 99211208, implementation 0a04814a. Darwin 27.3 arm64, rustc 1.100.1,
Clang 23.1.8, Python 3.15.3. Use a debug build with debug info and
incremental compilation disabled.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo build --locked --offline -p slime-cli
SLIME_BIN="$PWD/target/debug/slime" python3 -B - <<'PY'
from pathlib import Path
import runpy
check=runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
check.__globals__["PROGRAM"]=Path('crates/slime-cli/tests/packed_swap.slime').read_text()
check()
PY
target/debug/slime build crates/slime-cli/tests/packed_swap.slime --target native --emit-llvm --out target/swap/after
rg 'define .*reverse| = load i(8|16), ptr' target/swap/after/*.ll
cargo clippy --offline --locked -p slime-llvm --all-targets --no-deps -- -D warnings
cargo test --locked --offline -p slime-cli --test packed_swap --test native_handles -- native_exchange_uses_element_storage_width native_views_preserve_foreign_storage_across_calls_and_splits c_fixed_arrays_preserve_width_and_value_semantics
```

The u32 control passed. Reversing 22 bytes with spare capacity returned
1001 natively and 0 on the VM and JIT. LLVM addressed single bytes but
exchanged four bytes at each address. Both operands now use the resolved
place's storage type and writeback. Generated loads use i8 and i16 with
alignment 1 and 2. VM, JIT, native and Wasm returned 0, including signed
i16, self exchange and the last byte of an exact three-byte allocation.
Three focused integration tests and LLVM lint passed. Local debug rebuild
11.24 s, CLI 166490720 to 166490832 bytes. Release cost and cross-platform
verification remain open. This covers a compiler dependency of the Blood port.
