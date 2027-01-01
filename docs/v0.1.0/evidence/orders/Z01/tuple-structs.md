# Z01 tuple struct HIR

At 321c73c5 the named struct control and rejection cases passed but
tuple construction raised E0308 and a constant constructor raised E0321.
The independent Rust executable printed 42. The incremental case is
af1e9fa9. At ff414bb0 changing a field from i32 to u32 preserved
DefHash(7154714620097299916). At b5220b62 a one-slot pattern also
incorrectly matched a two-field tuple struct.

0a0870b2 registers positional constructors before lowering bodies,
retains visibility and attributes on numbered fields, and normalizes
calls and patterns by resolved definition identity. Incremental body
edits reconstruct constructor arities. The definition hash now includes
tuple field count, visibility, attributes and types. Generic arguments
participate in type hashing, including inside other declarations.

At a2834327 after merging ce84fe4b, 45 HIR tests passed in 9.468 s and
nine Python tests passed in 6.697 s. Strict scoped Clippy passed. Read,
mutation, nested generic destructuring, constants, Self construction,
shadowing and named controls matched 42 on VM, JIT, native and Wasm,
with Wasm trap checks. A separate qualified constructor and import alias
package passed on VM, JIT and native. Negative controls cover constructor
arity and type, named structs, missing pattern fields, invalid indices and
nonconstant payloads. Both pointer widths matched cold lowering after a
body edit, including field records and function bodies.

macOS 27.3.1 arm64, Rust 1.100.1, LLVM 23.1.8, Python 3.15.3,
Node 26.15.1. CLI debug bytes were 179,582,992 before, 179,655,248
after on the same 8b7bef73 base, and 179,699,968 after the base merge.
The merged rebuild took 20.301 s under load. Merged CLI SHA-256
`8a9b8f75118ab15c3a8aebc3a1bd2cbf1d4c7296cd1a4f7ebd044325cef61dbb`.
Test log SHA-256 digests were
`aab4ba1e3949035b4ca1b17894298b0b5a11d81110661e57bd0070342eea8c04`
and `bf7ab12e03259b8fb4153c4c71edea80401f61c06028ccc5e9d04bb522be44ab`.

The existing translated diagnostics dependency from f131a12f still
fails with 518 errors. FileId and ErrorCode construction and projections
resolve. Associated constants, arbitrary static storage, explicit
constructor type arguments, GPU, corpus, release size and quiet timings
remain open. Check SHA-256
`9103f87583bdd30438d9966588d9fdcfa97bdccf7a5ab5f6b5b3fcf42a69de3a`.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
export SLIME_BIN="$PWD/target/debug/slime"
time cargo build -q --offline --locked -p slime-cli
wc -c "$SLIME_BIN"
shasum -a 256 "$SLIME_BIN"
time python3 -B crates/slime-hir/tests/test_tuple_structs.py -v >target/tuple-all.log 2>&1
time cargo test -q --offline --locked -p slime-hir >target/tuple-hir.log 2>&1
cargo clippy -q --offline --locked --no-deps -p slime-hir --lib --test tuple_snapshot -- -D warnings
"$SLIME_BIN" check ../jan-migration/target/first-hir/deps/slime_diagnostics --offline >target/tuple-final-diag.log 2>&1
grep -c '^error' target/tuple-final-diag.log
shasum -a 256 target/tuple-{all,hir,final-diag}.log
```
