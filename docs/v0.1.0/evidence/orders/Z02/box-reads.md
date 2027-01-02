# Z02 read arguments and indexed fields

The pinned Blood CBOR reader repeatedly visits boxed child values and
matches keys in an array of map entries. On 2cf78892 the minimal reproducer
f14c5e12 failed with E0301 for a borrowed child and E0401 for a projected
key. With the first checker change alone, 8fc64959 exposed a second issue.
A non-Copy enum with scalar payloads used a value parameter in MIR, giving
E_TYPE_MISMATCH when the input was already a view.

Implementation 965b3b74 shares the read-parameter rule between the checker
and lowering. Non-Copy named enums use a shared argument even when none
of their variants have drop glue. The caller must supply the exact
referent type in normal mode to a read parameter. An indexed field in a
pattern uses the existing indexed-place loan tracking. Additional controls
in 0a4775f1 require the specific escape and overlap diagnostics.

Darwin 27.3 arm64, Rust 1.100.1, Clang 23.1.8, Node 26.15.1.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo build --offline --locked -q -p slime-cli
export SLIME_BIN="$PWD/target/debug/slime"
time python3 -Bu crates/slime-cli/tests/box_and_row_reads.py
"$SLIME_BIN" test crates/slime-cli/tests/box_fieldless.slime --backend jit --no-record
cargo test --offline --locked -q -p slime-cli --test enum_places --test l03_review_adversarial
cargo clippy --offline --locked --lib -p slime-check -p slime-lower --no-deps -- -D warnings
wc -c "$SLIME_BIN"
```

Eight negative controls rejected. Recursive reads and repeated row matches
returned zero, with zero additional heap allocations, on VM, JIT, native
and Wasm in 1.04 s combined. The scalar enum test passed on JIT. All
16 related CLI tests and strict Clippy passed. The debug binary grew
from 166,553,664 to 166,553,760 bytes. Release size and performance
qualification remain open. This addresses two compiler diagnostics in the
translation and leaves whole-package CBOR execution to the reader work.
