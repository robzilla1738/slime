# Storage widths in enum comparisons

At 4a3a2854, a Record of two bytes compared with an equal slice passed checking
but trapped with native alignment code 10. At f6c89b63, the nominal declaration
and type arguments now determine the stride of projected slice operands. Both
equal and unequal values, unaligned subranges, and 16-bit words pass on VM, JIT,
native and Wasm. The independent signed-byte and high-byte cases also pass.
Darwin 27.3 arm64, Rust 1.100.1, LLVM 23.1.8, Python 3.15.3. The four-engine
probe took 2.58 s and the development CLI measured 166785616 bytes. Strict
lowering lint passed. Cross-platform and qualified release costs are open.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo build -q --offline --locked -p slime-cli
export SLIME_BIN="$PWD/target/debug/slime"
python3 -B - <<'PY'
from pathlib import Path
import runpy
check = runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
check.__globals__["PROGRAM"] = Path("crates/slime-lower/tests/slice_width.slime").read_text()
check()
PY
wc -c target/debug/slime
cargo clippy --offline --locked -q -p slime-lower --no-deps --lib -- -D warnings
```
