# Shortest decimal output for binary64

Darwin 27.3 arm64, rustc 1.100.1, LLVM 23.1.8 and Python 3.15.3.
Proof af19a964 reported E0211 for the missing export. The u64 offset
control passed. Version bf0a8f15 uses base-10 limbs to compare both
neighbors against the exact rounding interval. It preserves signed
zero and rounds ties to an even decimal digit. The caller provides
storage and errors leave it unchanged. Fixed-point formatting is
unchanged.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo build --offline --locked -p slime-cli
export SLIME_BIN="$PWD/target/debug/slime"
"$SLIME_BIN" test std/io.slime --no-record
"$SLIME_BIN" test std/tests/shortest_decimal.slime --no-record
python3 -B std/tests/test_shortest.py
wc -c std/io.slime
```

All five original I/O tests and three additional tests passed.
Python's shortest representation with the required notation thresholds
matched 189 inputs each on VM, JIT, native and Wasm. The cases include
the two sides of decimal transitions, subnormals, the maximum finite
value, half-way cases and seeded arbitrary bits. The new tests took
0.14 s on VM. Fresh debug build 57.41 s, CLI 166491312 bytes. Library
source grew from 50153 to 56545 bytes. The 86-limb stack array and
large-exponent multiplication cost need measurement in qualification.
The translated Decimal package and self-hosted parity remain separate.
