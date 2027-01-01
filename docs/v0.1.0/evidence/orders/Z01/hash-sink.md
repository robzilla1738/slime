# Z01 standard Rust Hasher

At b5a4c6f8 Rust returned 42 and the custom trait control passed.
The translator flagged M_DEREF on a borrowed byte. Direct Slime
checking also found E0211 on the imported trait and E0316 on
conflicting finalizers. 6c0ed6f6 preserves the slice reference depth and
mutable receiver reborrowing. a65c866d keeps dispatch through a Slime
trait with native-order unsigned defaults and signed forwarding.

On macOS arm64 27.3.1, Rust 1.100.1, LLVM 23.1.8 and Slime SHA-256
`fa2be42696484b85b9908803f7708f8433c6783a90604f7e9ea72df13d16ea52`,
both the aliased trait case (42) and signed override (259) matched
Rust on VM, JIT and native. All 16 focused tests passed in 5.598 s
including build time. Scoped strict Clippy passed. Debug translator
size went from 11,858,688 bytes at e5e63489 to 11,985,296 bytes.
Translation took 1.816 s under load. HIR checking still fails on 7
errors, down from 8. Only the missing std.hash.Hasher trait disappeared.
Log SHA-256
`c604af272affcd681e68450bf06ba2ce0719051d363faec903245bd6e9d210a9`.

This proof covers standard implementations in the translated module,
generic parameter and where bounds. Derived Hash, cross-module uses,
opposite-endian targets, Wasm, release cost and full corpus work remain
open.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=1
export SLIME_BIN="$PWD/../jan-dispatch/target/release/slime"
cargo build -q --offline --locked -p slime-migrate
wc -c target/debug/slime-migrate
time cargo test -q --offline --locked -p slime-migrate --test z01_hash_sink --test z01_forward_mut --test z01_mutable_iteration --test review_mutable_slots --test z01_owned_iteration
cargo clippy -q --locked --offline -p slime-migrate --lib --test z01_hash_sink --no-deps -- -D warnings
time target/debug/slime-migrate crate crates/slime-hir -o target/hash-hir --json >target/hash-hir.json
"$SLIME_BIN" check target/hash-hir --offline >target/hash-hir.log 2>&1
grep -c '^error' target/hash-hir.log
shasum -a 256 target/hash-hir.log
```
