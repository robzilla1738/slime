# Resolving inferred trait inputs for Z02

The graph translation exposed a compiler panic at 08beb217. A bounded
call received a record whose nested argument was still being inferred.
The impl probe treated its caller's inference variable as an index into
the probe's fresh unification table. In 7998a588 the concrete controls
passed and both late-type cases panicked. faa1766e keeps pending inputs
with the caller through body inference and tests them before its active
bounds go out of scope. Independent impl probes reject foreign variables.

Two valid calls also exposed dispatch mistakes after inference. At
1e2c674b the second receiver selected the first specialization, producing
a MIR mismatch. The associated call in 96fa7d8c returned 2 instead of 0.
cd4e1186 uses the full receiver and the selected impl's type arguments
for both. Overloads that require trait arguments retain their existing
resolution path.

On macOS 27.3.1 arm64, Rust 1.100.1, LLVM 23.1.8 and Node 26.15.1:

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-target}
cargo test -q --offline --locked -p slime-check --test deferred_trait_inputs --test l04_review_adversarial --test l04_trait_conformance_30 --test l04_traits_and_inference
cargo test -q --offline --locked -p slime-lower --test trait_generics --test l04_lowering_parity -- generic_trait static_trait_loop
cargo clippy -q --offline --locked -p slime-check -p slime-lower --lib --no-deps -- -D warnings
cargo build -q --offline --locked -p slime-cli
export SLIME_BIN="$CARGO_TARGET_DIR/debug/slime"
python3 -B - <<'PY'
from pathlib import Path
import runpy
check = runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
for case in ("deferred_trait_dispatch", "deferred_trait_assoc"):
    check.__globals__["PROGRAM"] = Path(f"crates/slime-check/tests/{case}.slime").read_text()
    check()
PY
wc -c "$SLIME_BIN"
```

The 36 checker cases and three lowering cases passed, including E0318 for
the incompatible later argument. Scoped Clippy passed. Both programs
returned zero on VM, JIT, native and Wasm without a trap in 6.57 seconds
combined. The development CLI was 167,137,328 bytes, up 26,432 bytes
from 08beb217. Graph now returns ordinary migration diagnostics instead
of crashing the compiler. Its remaining features, cross-platform
verification and release measurements are open.
