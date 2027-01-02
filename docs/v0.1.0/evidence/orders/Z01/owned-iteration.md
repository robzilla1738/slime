# Z01 consuming vector-backed iterators

At e9be2e3b the Rust reference produced 9424242. Slime failed with
E0211 for IntoIterator. The custom trait, method and associated type
controls passed. At 0fac33b9 the Rust fixture uses vec! and names the
missing digit on failure. Clippy passed, with the same Rust answer and
the same translation failure.

At fab112b4 a direct forwarding implementation transfers the vector to
an owned iterator and reverses it once. Each next call then pops one
element without cloning. The explicit and implicit loops share the same
method and a partially consumed iterator resumes at its next element.
Generic owned strings in the aliased trait case yielded 12 in order.

On macOS arm64 27.3.1, Rust 1.100.1, LLVM 23.1.8 and Slime SHA-256
`fa2be42696484b85b9908803f7708f8433c6783a90604f7e9ea72df13d16ea52`,
all 10 tests passed in 3.086 s including build time. VM, JIT and native
matched Rust, and scoped Clippy passed. Debug translator size went from
11,811,312 at fed78915 to 11,858,688 bytes. HIR translation took 1.835 s
under load. Checking still fails with 8 errors, down from 9. Only the
unresolved IntoIterator trait on DiagnosticBag disappeared. Check log
SHA-256 `db871b68382e884b87ce5fc8f21f1649c3b729b75e28d154de61f8a002657502`.

Generic IntoIterator parameter bounds and extend calls, other iterators,
cross-module conversions, Wasm, full corpus coverage and release costs
remain open. A separate tuple struct probe still reports E0308 on the
constructor and E0306 on the numeric field.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=1
export SLIME_BIN="$PWD/../jan-dispatch/target/release/slime"
cargo build -q --offline --locked -p slime-migrate
wc -c target/debug/slime-migrate
time cargo test -q --offline --locked -p slime-migrate --test z01_owned_iteration --test z01_mutable_iteration --test z01_from_str
cargo clippy -q --locked --offline -p slime-migrate --lib --test z01_owned_iteration --no-deps -- -D warnings
time target/debug/slime-migrate crate crates/slime-hir -o target/owned-hir --json >target/owned-hir.json
"$SLIME_BIN" check target/owned-hir --offline >target/owned-hir.log 2>&1
grep -c '^error' target/owned-hir.log
shasum -a 256 target/owned-hir.log
```
