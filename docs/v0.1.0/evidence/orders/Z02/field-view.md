# Borrowed reader cursors

81e27998 rejected advancing a cursor while a distinct patch field was
in use. The overlapping replacement correctly failed with E0404.
14bad8c1 keeps the selected path of an untracked parameter supplying
a shared slice or string. Existing backing loans are still followed.
The checker still rejects the overlapping assignment. A two-byte
reader returned the expected bytes on VM, JIT, native and Wasm.
Mutable bindings of temporary row views remain forbidden.

Apple arm64 Darwin 27.3, LLVM 23.1.8 and Rust 1.100.1. Forty checker
tests passed, the backend test took 3.11 s, strict checker lint passed
and the aggregate debug CLI was 167,175,008 bytes. Release size,
full Diff and other ownership shapes remain open.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo test --locked --offline -q -p slime-check --test view_record_sources --test t05_views --test l02_review_check
cargo test --offline --locked -q -p slime-lower --test view_cursor
cargo build --locked --offline -q -p slime-cli
cargo clippy -q --offline --locked -p slime-check --test view_record_sources -- -D warnings
wc -c "${CARGO_TARGET_DIR:-target}/debug/slime"
```
