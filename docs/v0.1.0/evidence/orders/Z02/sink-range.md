# Inferring mutable sink targets

Darwin 27.3 arm64, Rust 1.100.1, LLVM 23.1.8, Python 3.15.3.
At 160ce374 the explicit slice argument worked but the adjacent
inferred slice returned E0405. When the formal type is still fresh
the argument now supplies the slice shape for loan checks.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo build --locked --offline -q -p slime-cli
export SLIME_BIN="$PWD/target/debug/slime"
python3 -B - <<'PY'
from pathlib import Path
import runpy
check = runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
check.__globals__["PROGRAM"] = Path("crates/slime-lower/tests/generic_sink.slime").read_text()
check()
PY
sed 's/feed(mut/feed.<[u32]>(mut/g' crates/slime-lower/tests/generic_sink.slime >target/typed.slime
"$SLIME_BIN" run target/typed.slime --no-record
sed 's/as_mut_slice/as_slice/' crates/slime-lower/tests/generic_sink.slime >target/readonly.slime
"$SLIME_BIN" check target/readonly.slime
cargo test -q --locked --offline -p slime-lower --test trait_generics --test slice_views
cargo clippy --offline --locked -q -p slime-check --lib --no-deps -- -D warnings
wc -c "$SLIME_BIN"
```

VM, JIT, native and Wasm returned zero. The read-only control failed
E0405 at both calls. Eleven tests passed in 1.99 seconds plus scoped
lint. Debug CLI size unchanged at 167291024 bytes. Release timing
and the complete graph translation remain open.
