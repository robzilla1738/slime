# Mutable inline callback arguments

At 40e8c8ba a mutable closure argument to a function expecting fn([u8],
mut u64) failed to lower with E0323. Let-bound closure lowering already
used the passing mode. a5998572 uses that parameter ABI for inline
arguments too. The captured bias is independent of the writable accumulator.

Darwin 27.3 arm64, Rust 1.100.1, Python 3.15.3, LLVM 23, Node 26.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo build --locked --offline -p slime-cli
stat -f %z target/debug/slime
export SLIME_BIN="$PWD/target/debug/slime"
python3 -B - <<'PY'
from pathlib import Path
import runpy
check = runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
check.__globals__["PROGRAM"] = Path("crates/slime-lower/tests/mutable_callback.slime").read_text()
check()
PY
cargo test --offline --locked -p slime-lower --test lists_maps_closures --test t10_dyn_closures_shared_parity
cargo clippy --offline --locked -p slime-lower --no-deps --lib -- -D warnings
```

Four engines returned zero, including two writes to the same accumulator
on separate calls, updates to two distinct mutable arguments, and no new
heap allocation. Six closure and ownership tests passed in 34.26 s. Strict
Clippy passed. Debug CLI 166,746,704 bytes. Pattern parameters beyond
bindings and wildcards, MessagePack completion and performance are open.
