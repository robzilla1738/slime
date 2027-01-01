# Transfer removed collection rows

Darwin 27.3 arm64, Rust 1.100.1, Clang 23.1.8, Python 3.15.3.
In 7ff5723d the debug VM overflowed its host stack popping the first
of 2,000 nested arrays. The five-layer control returned zero. A read
cloned all remaining descendants before each removal. 6f54d37d uses
the existing TableTake operation for swap and stable removal and pop.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo build --locked --offline -p slime-cli
sed 's/2000usize/5usize/g' crates/slime-lower/tests/deep_pop.slime >target/shallow.slime
target/debug/slime run target/shallow.slime --backend vm --no-record
export SLIME_BIN="$PWD/target/debug/slime"
python3 -B - <<'PY'
from pathlib import Path
import runpy
check = runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
check.__globals__["PROGRAM"] = Path("crates/slime-lower/tests/deep_pop.slime").read_text()
check()
PY
cargo test --offline -q --locked -p slime-lower --test collections --test empty_collection_accounting --test t06_collections_parity --test scoped_collections --test aggregate_drop 
cargo clippy -q --offline --locked -p slime-lower --no-deps --lib -- -D warnings
wc -c "$SLIME_BIN"
```

All four engines returned zero including packed byte cases. Debug CLI
167110992 bytes. The translated MessagePack suite plus independent
case passed 93/93 on the debug VM in 5.90 s. Of 32 collection cases,
31 passed. The failing by_value_options_preserve_payload_transfer_across_matches
also failed on 882afbc5 without this change. That ownership regression
needs a separate correction. Scoped lint passed. Release costs are open.
