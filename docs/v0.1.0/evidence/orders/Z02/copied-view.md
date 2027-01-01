# Copying a borrowed grade through a parameterized trait

Darwin 27.3 arm64, Rust 1.100.1, Clang 23.1.8 and Node 26.15.1.
At ff43b300, forwarding a view worked but both concrete and generic
reads failed E0310. bb969a6d preserves bound arguments and reads Copy
targets. a31fd1ca caught a mismatched implementation accepted without
a method call. b6f9e987 also exposed an E0301 for two valid overloads.
3b188543 checks the actual arguments and uses them for specialization.
22d61182 failed to infer the weight type without a return constraint.
b9cf5a97 infers from active bounds and unique receiver implementations.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo build --offline --locked -p slime-cli
echo 'fn pass(owner: view u64) -> view u64 { owner }' >target/viewcontrol.slime
target/debug/slime check target/viewcontrol.slime
 cargo test -q --offline --locked -p slime-check --test explicit_bound_args --test deferred_trait_inputs --test l04_review_adversarial --test l04_trait_conformance_30 --test l04_traits_and_inference && cargo clippy -q --locked --offline -p slime-check -p slime-hir -p slime-lower --lib --no-deps -- -D warnings
export SLIME_BIN="$PWD/target/debug/slime"
python3 -B - <<'PY'
from pathlib import Path
import runpy
check = runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
for name in ["copied_view", "copied_overloads", "inferred_read"]:
    check.__globals__["PROGRAM"] = Path(f"crates/slime-check/tests/{name}.slime").read_text()
    check()
PY
wc -c "$SLIME_BIN"
```

All 38 checker cases and scoped lint passed. Three programs returned
zero on VM, JIT, native and Wasm. The negative cases cover owning data,
mutable references, unbounded parameters and wrong-width implementations.
Debug CLI 167,258,176 bytes versus 167,110,992 on the row transfer branch,
including the parallel inference repair. Checker test bodies took under
one second. Release size and timing are open. Graph still needs translation
work. Row transfer in this branch's ancestry remains under separate review.

Independent review exposed E0409 for a trait declaring an explicit
receiver origin. The abstract receiver now has the same nominal Self
type used by the signature checker. The reviewer snapshot returned zero
on VM. A free read of a Copy parameter still failed E0409. Debug CLI
167,247,600 bytes. Use the independent test from the staging merge.

```sh
cargo build --offline --locked -p slime-cli
target/debug/slime run crates/slime-check/tests/review_copied_snapshot.slime --no-record
echo 'fn wrong(x:u64) -> view u64 from x { x }' >target/copied_origin.slime
target/debug/slime check target/copied_origin.slime
```
