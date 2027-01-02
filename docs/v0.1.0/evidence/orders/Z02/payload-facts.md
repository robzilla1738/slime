# Inspect or transfer built-in sum payloads

Darwin 27.3 arm64, Rust 1.100.1, LLVM 23.1.8, Python 3.15.3.
The Option transfer case in scoped_collections failed on 882afbc5,
and 37322dc2 demonstrated the same E_MOVE_OUT_OF_BORROW on Result.
The read-only control passed. A transfer from a direct parameter
binding now selects a by-value signature. Indexed reads, nominal
enums and non-consuming arms remain borrowed.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo test -q --locked --offline -p slime-lower --test scoped_collections
cargo build -q --locked --offline -p slime-cli
export SLIME_BIN="$PWD/target/debug/slime"
python3 -B - <<'PY'
from pathlib import Path
import runpy
check = runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
for name in ["lower/tests/result_transfer", "cli/tests/option-else", "cli/tests/partial-match"]:
    check.__globals__["PROGRAM"] = Path(f"crates/slime-{name}.slime").read_text()
    check()
PY
sed '/let stamp = unpack(item)/a\
    if inspect(item) != 6usize { return 4i32 }
' crates/slime-lower/tests/result_transfer.slime >target/reused.slime
"$SLIME_BIN" check target/reused.slime 2>&1|head -6
wc -c "$SLIME_BIN"
cargo test -q --locked --offline -p slime-check --test generic_transfer && cargo clippy -q --locked --offline -p slime-check -p slime-lower --lib --no-deps -- -D warnings
```

All nine scoped tests and 20 generic transfer tests passed in 1.86 s
and 0.02 s of test time. VM, JIT, native and Wasm all returned zero
on both inspection and transfer controls. The negative reuse attempt
failed E_USE_AFTER_MOVE at the second call. Scoped lint passed.
Debug CLI grew from 167247600 to 167288384 bytes. Release measurements
and the separate ownership of nested generational table rows remain open.
