# Value arguments and temporary row reads

Proof 2dd6af18 reported four E_ALIAS_CONFLICT errors on arithmetic, comparison, flag masking and conversion in method and function calls. Change bb716516 carries pending exclusive loans across pure scalar computations. User calls and overloaded operators remain boundaries. A separate failure at a9011d20 moved a noncopyable row out through an immutable slice to inspect a copyable field. Change 358ed110 projects before choosing the field's access mode.

Darwin 27.3 arm64, Rust 1.100.1, Clang 23.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo build --offline --locked -p slime-cli
cargo clippy --offline --locked -p slime-lower --lib --no-deps -- -D warnings
cargo test --offline --locked -p slime-cli --test operand_order --test operand_order_review
export SLIME_BIN="$PWD/target/debug/slime"
python3 -B - <<'PY'
from pathlib import Path
import runpy
check = runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
for case in ("ordered_values", "temporary_row"):
    check.__globals__["PROGRAM"] = Path(f"crates/slime-lower/tests/{case}.slime").read_text()
    check()
PY
sed 's/assert toggle(mut item, item.flag == 2u64)/assert toggle(mut item, toggle(mut item, true))/' crates/slime-lower/tests/ordered_values.slime >target/nested_write.slime
"$SLIME_BIN" run target/nested_write.slime --no-record
```

Both programs returned zero across VM, JIT, native and Wasm with no trap. The final command must reject the nested mutable call with E_ALIAS_CONFLICT. The operand order tests and strict library lint passed. Rebuilds took 13.62 and 14.86 seconds. Neither change adds runtime ownership metadata. No claim of general package parity.
