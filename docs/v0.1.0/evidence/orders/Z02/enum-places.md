# Enum payload ownership

Proof 18cc6f64, change 1a367223 on Darwin 27.3 arm64, Rust 1.100.1,
Clang 23.1.8, Python 3.15.3. Reading an Option of String before a
let-else consumed the option. Omitting the read passed. A match on a
field also consumed the enclosing record even on the scalar arm.
Both failures were E_USE_AFTER_MOVE in MIR.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo test --offline --locked -p slime-cli --test enum_places
sed '/assert eq/d' crates/slime-cli/tests/option-else.slime >target/no-eq.slime
target/debug/slime run --no-record target/no-eq.slime
SLIME_BIN="$PWD/target/debug/slime" python3 -B - <<'PY'
from pathlib import Path
import runpy
check=runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
for case in ("option-else","partial-match"):
    check.__globals__["PROGRAM"]=Path(f"crates/slime-cli/tests/{case}.slime").read_text()
    check()
PY
cargo test --offline --locked -p slime-lower --test control_patterns --test borrow_cleanup --test eager_owned_fallback --test l05_cleanup_and_from
cargo clippy --locked --offline -p slime-lower --lib --no-deps -- -D warnings
target/debug/slime check compiler/src/main.slime
```

Both programs returned zero on VM, JIT, native and Wasm, including
the owned String transfer in the other variant. Read arguments now
borrow owning enums. Match inspects the original non-linear enum
place and binds payloads only on the selected path. The 19 focused
regressions, self-host source check and strict lint passed. Local
test build 16.40 s, debug CLI 166491680 to 166491312 bytes.
Cross-platform call conventions and release cost remain open.
