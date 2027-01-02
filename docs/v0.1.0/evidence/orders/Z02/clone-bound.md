# Generic Clone through nested storage

Darwin 27.3 arm64, Rust 1.100.1, Clang 23.1.8, Python 3.15.3.
At e71f08c5 direct Clone and vector Clone failed E0310 inside a
bounded function. A generic call accepted an opaque atomic resource.
The checker now applies the structural derive rules to concrete inputs
and uses the active bounds inside a generic body.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo build -q --locked --offline -p slime-cli
export SLIME_BIN="$PWD/target/debug/slime"
python3 -B - <<'PY'
from pathlib import Path
import runpy
check = runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
check.__globals__["PROGRAM"] = Path("crates/slime-check/tests/clone_bound.slime").read_text()
check()
PY
echo 'fn bad<T: Clone>(input: T) {} fn main() { bad(AtomicU64.new(1u64)) }' >target/opaque_clone.slime
"$SLIME_BIN" check target/opaque_clone.slime
cargo test -q --locked --offline -p slime-lower --test scoped_collections --test trait_generics && cargo test -q --locked --offline -p slime-check --test l04_traits_and_inference --test deferred_trait_inputs && cargo clippy -q --locked --offline -p slime-check -p slime-lower --lib --no-deps -- -D warnings
wc -c "$SLIME_BIN"
```

A cloned record owns separate vector and string buffers. Mutating
the copy preserved the original in VM, JIT, native and Wasm.
The resource call failed E0318. All 25 targeted tests and scoped
lint passed. Test bodies took about 3.3 seconds, debug CLI grew from
167288384 to 167290608 bytes. Release measurements and full Graph
translation remain open.
