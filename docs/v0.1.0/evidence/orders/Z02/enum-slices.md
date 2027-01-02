# Constructor array loans for Z02

On macOS 27.3.1 arm64 with Rust 1.100.1, the explicit slice control
checked and ran under JIT. At 1278da1d, the corresponding fixed arrays
in b02aca74 and 6dce30ad passed checking but failed MIR verification.
The MessagePack export at jan-port17 8573c769 had eight such payload
mismatches. The checker also missed array owners when a constructor
borrowed the array as a slice, leaving escapes for the MIR verifier.

c7371815 coerces to the instantiated payload or declared field while
evaluating inputs in source order. Loan collection uses these same slots
to find owners and temporaries, including qualified and named variants.
cbb74754 adds a read-only control independent of structural comparison.
Explicit slices also reproduced a pre-existing native alignment trap
during structural comparison. The combined proof includes its separate
repair f6c89b63. No backend, allocation budget, or test was disabled.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo build --locked --offline -p slime-cli
cargo clippy --locked --offline -p slime-check -p slime-lower --lib --no-deps -- -D warnings
cargo test --locked --offline -q -p slime-check --test l02_review_check
cargo test --locked --offline -q -p slime-lower --test generic_slices --test slice_views
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-target}
export SLIME_BIN="$CARGO_TARGET_DIR/debug/slime"
stat -f '%z' "$SLIME_BIN"
python3 -B - <<'PY'
from pathlib import Path
import runpy
check = runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
for case in ("enum_slice_reads", "enum_slice_literals"):
    check.__globals__["PROGRAM"] = Path(f"crates/slime-lower/tests/{case}.slime").read_text()
    check()
PY
python3 -B crates/slime-lower/tests/enum_slice_loans.py
```

The seven negative checks rejected five local or temporary escapes,
an element type mismatch and mutation of live backing storage.
All 17 related Rust tests and focused Clippy passed. The two positive
programs returned zero on VM, JIT, native and Wasm with no traps.
Both programs and negative controls together took 6.54 seconds.
The unstripped development CLI was 166,779,920 bytes, 768 bytes larger
than the build before combining the separate width fix. That comparison
does not establish release size or performance. The eight payload errors
are gone. MessagePack also needs separate fixes for forwarding a cursor
borrow and capturing a mutable receiver. No package or release acceptance
is implied.
