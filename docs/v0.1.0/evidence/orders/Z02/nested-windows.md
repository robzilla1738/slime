# Nested shared range reads for migration

At 0f6b9d5d, test 8ccb6cdf rejected the second and third shared ranges
with E_ALIAS_CONFLICT on the original vector. The direct range and
two write-conflict controls behaved as expected. A smaller shared
range uses the access already granted to its shared source. The source
still has to be initialized and available and its backing loans stay
live through the last use of the narrower window. Reacquiring the
original mutable loan as a new reader was the false conflict.

On macOS arm64 27.3, Rust 1.100.1, LLVM 23.1.8 and Python 3.15.3,
all four probes passed in 8.385 s. The two writes while the nested
window was live were still rejected. All twelve MIR borrow tests
passed in 0.10 s, both existing window permission suites and scoped
Clippy passed. An independent CSV reproduction also returned zero.
The debug CLI was 179,385,696 bytes. This change affects compile-time
analysis. Migration parity, performance and full qualification remain open.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo build -q --offline --locked -p slime-cli
export SLIME_BIN="${CARGO_TARGET_DIR:-target}/debug/slime"
python3 -B crates/slime-lower/tests/nested_windows.py -v
python3 -B crates/slime-lower/tests/window_permissions.py
python3 -B crates/slime-lower/tests/window_fill_permissions.py
cargo test --offline --locked -q -p slime-mir --lib borrow::
cargo clippy -q --offline --locked -p slime-mir --lib --no-deps -- -D warnings
wc -c "$SLIME_BIN"
```
