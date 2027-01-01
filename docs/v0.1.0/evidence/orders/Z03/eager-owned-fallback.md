# Z03 Rust reference repair for owned unwrap_or

Base `53441cd2`, proof `aa704483`, native counter correction `60971fd0`,
extra controls `d4efbda5`, implementation `19201690`. Local arm64 Mac,
macOS 27.3.1, rustc 1.100.1, Cargo 1.100.1, Clang 23.1.8, Node 26.15.1.

The original scalar control passed. Ownership verification rejected the
String cases with E_COPY_NON_COPY after selecting a non-Copy payload.
A move-aware merge alone exposed a second bug. On failure the VM released
one of two Strings. Native released eight of nine across the five calls.
The error payload survived because the success edge moved a downcast field
and the failure edge never dropped its owning enum.

The native and Wasm probe originally observed table column storage. Compact
String storage frees its byte pointer directly. The separate correction
counts non-null allocator releases instead, keeping nine as the expected
count. The independent VM allocation and free counters confirmed the leak.

The selection now yields a local. Lowering reads that local by its concrete
type and drops an owned error on the edge that consumes the fallback.
The receiver and fallback still evaluate once in source order.

Run from the worktree root with LLVM 23, Clang and LLD on PATH.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export CARGO_TARGET_DIR="$PWD/target"
rustfmt --edition 2021 --check crates/slime-lower/tests/eager_owned_fallback.rs
time cargo test --locked -p slime-lower --test eager_owned_fallback
wc -c crates/slime-lower/tests/eager_owned_fallback.rs
```

All five tests passed in 0.53 seconds, 5.858 seconds including the focused
rebuild with dependencies cached. The implementation changed two Rust
files, adding 37 lines and removing nine. The test file is 7,547 bytes.

| Case | Return | VM and JIT allocations and releases |
| --- | ---: | ---: |
| Present | 104 | 2 |
| Absent | 107 | 1 |
| Success | 2 | 2 |
| Failure with owned error | 5 | 2 |
| Discarded success | 1 | 2 |

Native and Wasm O3 returned the independent combined result 219 and nine
non-null frees. VM and JIT also counted each user destructor once and
balanced a single owned error behind a Copy success type. These owned heap
values are outside the shader subset. Broader host CI and guarded binary
size and performance remain unqualified.
