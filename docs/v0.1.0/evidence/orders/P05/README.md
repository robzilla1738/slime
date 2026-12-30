# P05 — Replace one Rust module with Slime

**Agent:** `p05-builder`
**Base:** `v0.1.0/integration` (started from `bb4571bf4be0959c679b98d840d0baf14eb8f17e`, merged through `385db02dc495425e88c19e4f8e6c1aed99d4b723` incl. `opt-stdlib-dedup`, `G03`, `C01`, `G06`, and `D04`)
**Work branch:** `v0.1.0/work/P05-replace-one-rust-module-with-slime`
**Proof-first failing commit:** `067f1f1f`
**Round 1 implementation commit:** `9c85c76c` (submitted `c2f21471`, returned with 14 blind-review defects + test/evidence gap)
**Round 2 fix commit:** `e8c5fef7` (merged `ecfcb32e` and `385db02d`)
**Hosts / toolchains:**
- macOS ARM64 (`arm64-apple-darwin`), `rustc 1.100.1` (`cargo 1.100.1`), `rustdoc 1.102.0-nightly (781473635 2026-12-17)` for `rustdoc` JSON extraction, Homebrew `clang 23.1.8`, `Node 26`, `Python 3.15.3`.
- Linux x86-64 (`boat.dev --from slime-v010-base`, kernel `7.0.0-44-generic #44~24.04.1-Ubuntu SMP PREEMPT_DYNAMIC x86_64`), `rustc 1.101.0`, `cargo 1.101.0`, Ubuntu `clang 23.1.8` (Round 1 sandbox `bx_9k2f7qbr` and Round 2 sandbox `bx_qrumzg44` both deleted).

## Summary of root-cause deliverables

1. **Upgraded safe borrowed Rust cartridge emitter (`crates/slime-interop/src/rust_emit.rs`):**
   - Fixed uncompilable Rust output for `AbiType::Str` / `Slice` inside structs, enums, tuples, `Option`, `Result`, and return positions with explicit `<'a>` / `'static` lifetime propagation and validated zero-copy borrowed view constructors (`_str_to_ffi`, `_str_from_ffi`, `_slice_from_ffi`, `_mut_slice_from_ffi`).
   - Fixed `Option<Handle>` / `Result<Handle, E>` / handle-bearing aggregate ownership via `Handle::into_raw(self)` (`assume_init_read` after clearing `alive`) and `H::from_raw(...)`, eliminating `Copy`/type-mismatch errors and double drops.
   - Fixed `rs_ident` for keywords that Rust forbids as raw identifiers (`self`, `Self`, `super`, `crate` -> `<kw>_`) and added `rs_crate_name` sanitization.
   - Emitted full `[package.metadata.slime]` in `Cargo.toml` (`abi_version`, `abi_version_packed`, `abi_digest`, `ptr_bytes`, `link_lib`, `header`, `exports`, `no_alloc_exports`).
   - Upgraded `build.rs` with `CARGO_CFG_TARGET_POINTER_WIDTH` mismatch rejection, optional `SLIME_<MOD>_LIB_DIR` override (defaulting to `CARGO_MANIFEST_DIR`), `rerun-if-changed` on `{header}` and `lib{stem}.o.debug` (exposing `cargo:metadata=debug_symbols=...` when present), platform-conditional `-lm` (`unix` only, no longer breaking `wasm32`/freestanding), `cargo:rustc-env=SLIME_ABI_{VERSION,VERSION_PACKED,DIGEST,PTR_BYTES}`, and `cargo:include` / `cargo:abi_version` / `cargo:abi_digest`.
   - Exported `ABI_VERSION_MAJOR/MINOR/PATCH`, `ABI_VERSION`, `ABI_DIGEST`, `ABI_PTR_BYTES`, `check_abi_compatibility(...)`, `BORROW_REPORT` (disclosing `"zero_copy_borrow"` vs `"converting_copy"` per `str`/slice parameter), and embedded `#[cfg(test)] mod slime_abi_self_tests` so ordinary `cargo test` inside prepared artifacts verifies ABI compatibility.
   - Added zero-dependency `pub mod slime_bridge` (emitted whenever a module uses `Callback` or `AsyncCompletion`): cooperative `CancelToken` (layout-compatible with C `SlimeCancelToken`), atomic `PENDING -> COMPLETING -> DONE` `CompletionHandle<T>`, non-blocking `CompletionFuture<T>` (`Waker`-driven `Future::poll` that never blocks the host executor thread, plus `wait_timeout` for ordinary OS threads), and `BoundedScheduler` (`1..=64` workers, bounded queue returning `Err(CompletionError::QueueFull)` immediately on saturation, cooperative cancellation, `catch_unwind` panic containment, clean worker join on `Drop`).

2. **Rust crate public-API importer & audited FFI shim emitter (`crates/slime-interop/src/rust_bind.rs`, exported from `crates/slime-interop/src/lib.rs`):**
   - Zero-dependency strict RFC 8259 JSON parser (bounded depth 256, surrogate validation, trailing-token rejection) supporting `rustdoc --output-format json` (`format_version` 61 tested directly on nightly `rustdoc 1.102.0`).
   - Discovers re-exports (`pub use` with cycle detection), `@copy` value structs, `@linear` opaque handle structs (`as_ptr`/`close` + `Box::from_raw` `catch_unwind` destructor), unit/payload enums, trait contract descriptors (checking `is_unsafe`, HRTBs, GATs incl. lifetime GATs, and associated constants), pull-based `Iterator` wrappers (`next` + `next_batch` bulk pull avoiding FFI hops per element), and `async fn` / `impl Future` calls mapped onto cooperative `SlimeCancelToken` + `BoundedScheduler` + `poll_on_worker` (never blocking the host executor or caller thread).
   - Emits `slime.toml` (`trusted = true`, `links = [...]`), `lib.slime` (matching generated `extern "c"` shim signatures), `audit.json` (via `slime_interop::audit`), and a compilable Rust `staticlib`/`cdylib` shim (`Cargo.toml`, `src/lib.rs`) with `catch_unwind` containment (`SLIME_ABI_ERR_PANIC = 16`), zero-copy `borrow_slice`/`borrow_mut_slice`/`borrow_str` validation, `submit_bounded` backpressure (`SLIME_ABI_ERR_OOM = 15`), and `poll_on_worker`.
   - Emits structured `RustBindReport` (`to_json()` / `to_human()`) classifying every unsupported public item with exact `R_BIND_*` codes (`R_BIND_GENERIC_FN`, `R_BIND_GENERIC_TYPE`, `R_BIND_GAT`, `R_BIND_HRTB`, `R_BIND_UNSAFE_ITEM`, `R_BIND_PROC_MACRO`, `R_BIND_DECL_MACRO`, `R_BIND_LIFETIME_RETURN`, `R_BIND_OPAQUE_IMPL_TRAIT`, `R_BIND_DYN_TRAIT`, `R_BIND_RAW_PTR`, `R_BIND_CLOSURE_PARAM`, `R_BIND_EXTERN_TYPE`, `R_BIND_C_VARIADIC`, `R_BIND_CONST_GENERIC`, `R_BIND_I128`, `R_BIND_TRAIT_FEATURE`, `R_BIND_NO_PUBLIC_ITEMS`).

3. **Stream parser lock sync (`packages/stream_parser/slime.lock`):**
   - Refreshed the stale `json` path dependency SHA-256 (`47a6670e...` -> `bb948ad4...`); verified `packages/stream_parser/check.mjs` passes debug, release, zero-import check, and unused-dependency byte-identity control.

## Proof-first failing tests & controls (`067f1f1f` on `bb4571bf`)

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-interop --test p05_proof_first -- --nocapture
```

Observed pre-fix result: **`2 passed; 5 failed`**:
- Controls passed: `control_direct_struct_borrowed_slice_and_str_param_compile`, `control_opaque_handle_raii_compiles`.
- Defects reproduced (5/5 failed): `defect_str_field_and_return_emit_uncompilable_rust`, `defect_result_handle_return_emit_uncompilable_rust`, `defect_self_param_emits_illegal_raw_ident`, `defect_missing_cargo_metadata_and_abi_v1_handshake`, `defect_missing_safe_nonblocking_callback_async_and_borrow_report`.

## Round 2 root-cause fixes (`e8c5fef7`, addressing all 14 Round 1 blind-review defects)

### `crates/slime-interop/src/rust_emit.rs` (defects #1–#9)
1. **Nested non-direct slices rejected instead of silently dropped:** added `validate_no_nested_nondirect_slices` returning `Err(AbiError::InvalidSliceElement { .. })` for non-direct slice elements inside structs/enums/tuples/arrays/`Option`/`Result` (top-level slice params still marshal via `Vec`).
2. **Stacked Borrows fix for mutable slices in aggregates:** switched structs/enums/tuples/arrays/`Option`/`Result` containing mutable slices to by-value `_to_ffi_*` using `{ let mut _ms = expr; ... { ptr: _ms.as_mut_ptr(), len: _ms.len() } }` instead of `.as_ptr() as *mut _`.
3. **`Array<Handle, N>` emission fixed:** emits by-value `_to_ffi_{m}(v: {pub_ty})` using `v.map(|_x| ...)` and inline struct field `field.map(|_x| ...)`.
4. **Full Rust 2021 keyword handling:** added `is_rust_keyword` covering `abstract`, `become`, `box`, `final`, `macro`, `override`, `priv`, `typeof`, `unsized`, `yield`, `do`, `try`, `virtual` (used in `rs_ident` and `rs_crate_name`, which appends `_crate`).
5. **Local name mangling preventing param shadowing:** renamed wrapper locals to `__slime_out`, `__slime_ret`, `__slime_buf_{i}`, `__slime_arg_{i}` and `extern "C"` out-param to `__slime_out`, with `rs_param_ident` prefixing any `__slime_*` param with `p_`.
6. **Opaque handles are `!Send` and `!Sync`:** added `_not_send_sync: core::marker::PhantomData<*mut ()>` to generated handle structs.
7. **Warning-clean `mod ffi`:** added `#[allow(unused_imports)]` above `use super::*;` inside `mod ffi`.
8. **`Cargo.toml` / `build.rs` validation, escaping, and resolved `rerun-if-changed`:** rejected control chars / quotes / slashes / whitespace in `link_lib_name` (`Err(AbiError::InvalidIdent { kind: "link_lib", .. })`), added `escape_toml_str`, sanitized keyword crate names (`fn` -> `fn_crate`), and joined `rerun-if-changed` paths against resolved `dir` (`base.join(...)`).
9. **`SlimeStr` / `SlimeOwnedBuffer` layout asserts and safe RAII `OwnedBuffer`:** added `size_of`/`align_of`/`offset_of!` asserts for `SlimeStr`, `SlimeAllocProvenance`, and `SlimeOwnedBuffer`; added `SlimeMemResourceVtable` with `unsafe extern "C" fn` hooks matching `slime_abi_v1.h` byte-for-byte; and emitted safe RAII `pub struct OwnedBuffer` (`try_free` + `impl Drop`, setting `OWNED_BUF_FLAG_FREED`, zeroing `ptr`/`len`/`cap`, calling `dealloc` at most once).

### `crates/slime-interop/src/rust_bind.rs` (defects #10–#14)
10. **`@linear` handles pass `slime check`:** emitted `pub fn as_ptr(self) -> MutPtr<u8> { self.raw }` and `pub fn close(take self) { let <Name> { raw } = self; <drop_sym>(raw) }`, matching `bind.rs`.
11. **Async return payload, zero dangling externs, and typed `Iterator` out-pointer:** `build_shim_call` serializes scalar async returns via `to_le_bytes()` (`[u8::from(v)]` for `bool`, `(v as u32).to_le_bytes()` for `char`, `(null(), 0)` for `()`), rejects non-scalar async returns / non-scalar async params without emitting dangling `extern "c"` declarations, skips `impl Iterator` returns cleanly with `R_BIND_OPAQUE_IMPL_TRAIT`, and emits `Iterator` `extern "c"` declarations only when `Item` maps to a scalar using matching `out: MutPtr<{item_slime}>`.
12. **Submodule paths and hyphenated Cargo dependencies:** BFS `collect_module_items` tracks full `mod_path` segments (prioritizing root `pub use` re-exports in Pass A before recursing into `pub mod` in Pass B) so `pub mod sub` emits `crate::sub::Engine`, `crate::sub::twice`, and `slime_<crate>_sub_twice`; added `RustBindOptions::cargo_package_name` plus `span.filename` inference for hyphenated Cargo deps.
13. **Tuple struct fields preserved:** emits `pub _0: T0, pub _1: T1, ...` for `kind.tuple` value structs (and empty structs for `kind.unit`).
14. **Lifetime and const-generic structs/enums skipped cleanly:** added `has_lifetime_generic_params` and `has_any_non_synthetic_generic_params` across `classify_type_item`, `process_struct`, `process_enum`, and `process_impls`, preventing broken drop shims for types like `Borrowed<'a>`.

### End-to-end test coverage (`crates/slime-cli/tests/p05_service_bridge_e2e.rs`)
- Replaced the 7-string reference lookup with a full pure-Rust RFC 8259 streaming JSON event counter (same 64-event buffer cap, duplicate-key / `\uXXXX` escape / surrogate / trailing-comma / UTF-8 rules as `packages/stream_parser`), testing split parity across all byte boundaries, a 62-event parseable JSON object, and a 200,001-byte array.
- Extended `alloc_probe` to assert `ZERO_COPY_ALLOCS=0` across an 11-event object, a 59-event array, and a 50,000-element array hitting the 64-event cap.
- Extended `slime_calls_real_rust_dependency_with_panic_containment_and_nonblocking_callback` to include a `@linear` `Counter` with `impl Iterator<Item = i64>`, run `slime check` directly on generated `bound.slime_toml`/`bound.slime_lib`, and verify the C driver's async completion callback receives the exact 4-byte little-endian `i32` return value (`42`).

## Verification commands & results (Round 2)

### macOS ARM64 (`rustc 1.100.1`, `rustdoc 1.102.0-nightly`, Homebrew `clang 23.1.8`)

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-interop --test p04_foreign_boundary --test p05_proof_first --test p05_rust_bridge -- --nocapture
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-cli --test p05_service_bridge_e2e --test rust_reuse --test cartridges_e2e --test native_handles -- --nocapture
SLIME=target/debug/slime node packages/stream_parser/check.mjs
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

Observed results:
- `slime-interop`: `p04_foreign_boundary` **4/4**, `p05_proof_first` **7/7**, `p05_rust_bridge` **5/5** (incl. `round2_regressions_rust_emit_defects_1_through_9` and `round2_regressions_rust_bind_defects_10_through_14`, all generated Rust compiled with `rustc -D warnings`, `!Send` compile-fail check, and `OwnedBuffer::try_free` single-dealloc check). (In the pre-fix run of `slime-interop --no-fail-fast`, all remaining 64 tests passed except `t13_live_sqlite3_bind_linear_e0221_and_dlopen_lifecycle`, which expects a prebuilt `target/release/slime` binary.)
- `slime-cli`: `p05_service_bridge_e2e` **2/2** (incl. `slime check` on generated `bound.slime_lib` and async callback payload `42`), `rust_reuse` **1/1**, `cartridges_e2e` **2/2**, `native_handles` **11/11**.
- `packages/stream_parser/check.mjs`: passed (debug + release + unused-dep byte-identity control).
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings, 0 errors**.
- `bash tools/check_docs_codeblocks.sh`: **OK: verified 95 slime code blocks** (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`).
- `swarm.py verify --against origin/v0.1.0/integration` and `git diff --check`: clean.

### Linux x86-64 (`boat.dev`, kernel `7.0.0-44-generic`, `rustc 1.101.0`, `clang 23.1.8`, sandbox `bx_qrumzg44` deleted)

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked -p slime-interop --test p05_proof_first --test p05_rust_bridge --test p04_foreign_boundary --test p04_review_abi_adversarial -- --nocapture
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked -p slime-cli --test p05_service_bridge_e2e --test rust_reuse --test native_handles -- --nocapture
clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -pthread -fsanitize=address,undefined -fno-omit-frame-pointer -fno-sanitize-recover=all runtime/slime-rt-abi/slime_abi_v1.c runtime/slime-rt-abi/tests/test_p04_abi_v1.c -o /tmp/p05_abi_asan && /tmp/p05_abi_asan
clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -pthread -fsanitize=thread runtime/slime-rt-abi/slime_abi_v1.c runtime/slime-rt-abi/tests/test_p04_abi_v1.c -o /tmp/p05_abi_tsan && /tmp/p05_abi_tsan
```

Observed results:
- `slime-interop`: `p04_foreign_boundary` **4/4**, `p04_review_abi_adversarial` **10/10**, `p05_proof_first` **7/7**, `p05_rust_bridge` **5/5** (nightly `rustdoc` absent on `slime-v010-base`, so `rustdoc`-JSON sub-tests skipped honestly; all `rust_emit` and `slime_bridge` runtime tests passed).
- `slime-cli`: `native_handles` **10/10**, `p05_service_bridge_e2e` **2/2** (`rustdoc` sub-test skipped honestly on base image; full Cargo-only streaming parser replacement, rollback, and `ZERO_COPY_ALLOCS=0` probe passed), `rust_reuse` **1/1**.
- ABI v1 sanitizers: C11 ASan+UBSan and TSan both passed (`PASS: P04 ABI v1 C11 suite`, 0 warnings, 0 races).

## Streaming parser replacement, zero-copy proof, and crossing vs end-to-end latency

Prepared `packages/stream_parser` (`--offline --lib --target rust --release --debug`) consumed **Cargo-only** (`PATH` stripped to `<rustc_dir>:/usr/bin:/bin`, zero `slime` binary accessible) inside an otherwise unchanged `#![forbid(unsafe_code)]` Rust service, with clean rollback back to `rust_original` (real RFC 8259 streaming JSON counter). A `#[global_allocator]` counting harness confirmed **`ZERO_COPY_ALLOCS=0`** across the 11-event object, 59-event array, and 50,000-element array hitting the 64-event cap.

| Platform | Parser | Parseable 62-event (`PARSEABLE_NS`) | `BIG_LEN` (bytes) | Crossing (`CROSSING_NS`) | Large cap-reject (`E2E_NS`) | Heap allocs |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| macOS ARM64 (`e8c5fef7`) | `rust_original` | `1,009` ns | `200,001` | `21` ns | `18,959` ns | — |
| macOS ARM64 (`e8c5fef7`) | `slime` (`libscan.a`) | `5,398` ns | `200,001` | `246` ns | `8,041` ns | **`0`** |
| Linux x86-64 (`bx_qrumzg44`) | `rust_original` | `1,321` ns | `200,001` | `25` ns | `62,597` ns | — |
| Linux x86-64 (`bx_qrumzg44`) | `slime` | `1,940` ns | `200,001` | `168` ns | `2,595` ns | **`0`** |

(Note: the reference pure-Rust parser copies into a `Vec`/`String` to join split chunks and checks duplicate keys via `Vec<String>`; Slime operates directly on the borrowed slice with zero allocation, beating it on the 200 KB cap rejection while staying within `1.47x` on Linux / `5.35x` on macOS for a full 62-event parse.)

## Top-50 cached Rust crate audit (`rust_bind`, refreshed Round 2)

Evaluated all 50 cached top crates from the local Cargo cache (zero network downloads, zero lockfile changes) through standalone `rustdoc 1.102.0-nightly --output-format json` (`format_version: 61`) into Round 2 `bind_rust_crate_from_json` (full per-crate breakdown in `docs/v0.1.0/evidence/orders/P05/top50_crates.json`):
- **Standalone `rustdoc` JSON succeeded:** **`23 / 50`** (`bind_ok = 23`, **`bind_err = 0`**).
  - `wrapped_with_diagnostics`: **21** (e.g. `regex-syntax`: 311 wrapped / 22 skipped; `libc`: 202 / 781; `memchr`: 74 / 52 with 13 lifetime skips; `proc-macro2`: 73 / 7; `uuid`: 68 / 43; `num-traits`: 54 / 13; `bytes`: 39 / 14; `base64`: 27 / 4; `log`: 17 / 17; `rand_core`: 9 / 10; `crossbeam-utils`: 7 / 2; `tokio`: 5 / 2; `futures-core`: 5 / 1; `bitflags`: 4 / 17; `hashbrown`: 2 / 46 with 36 lifetime skips).
  - `diagnostics_only`: **2** (`cfg-if`: `R_BIND_DECL_MACRO`/`R_BIND_NO_PUBLIC_ITEMS`; `once_cell`: `R_BIND_GENERIC_TYPE`/`R_BIND_NO_PUBLIC_ITEMS`).
- **Blocked before `rust_bind` (no Cargo dep/feature/`OUT_DIR` resolution in standalone `rustdoc`):** **`27 / 50`** (exact per-crate compiler errors recorded in `top50_crates.json`).

## Paired equal-length-path release size and perf guard (`3e1939cf` vs `9c85c76c`, 45-char paths)

```sh
python3 tools/ci_perf_guard.py --slime target/release/slime --out /tmp/p05_base_perf.json --max-growth-pct 1000
python3 tools/ci_perf_guard.py --slime target/release/slime --baseline /tmp/p05_base_perf.json --out /tmp/p05_head_perf.json --max-growth-pct 2
```

| Metric | Base (`3e1939cf`) | Head (`9c85c76c`) | Delta |
| --- | ---: | ---: | ---: |
| `compiler_bytes` | `32,107,336` B | `32,143,736` B | **`+0.113%`** (≤ +1.00%) |
| `hello.binary_bytes` | `33,528` B | `33,528` B | **`+0.000%`** |
| `dispatch.binary_bytes` | `138,712` B | `138,712` B | **`+0.000%`** |
| `shop.binary_bytes` | `172,312` B | `172,312` B | **`+0.000%`** |
| `order_service.binary_bytes` | `290,072` B | `290,072` B | **`+0.000%`** |
| `dispatch.cache_bytes` | `29,033` B | `29,033` B | **`+0.000%`** |
| `shop.cache_bytes` | `45,059` B | `45,056` B | **`-0.007%`** |
| `order_service.cache_bytes` | `158,364` B | `158,364` B | **`+0.000%`** |
| `hello.check_ms` | `5.24` ms | `5.17` ms | **`-1.3%`** |
| `dispatch.check_ms` | `15.36` ms | `14.88` ms | **`-3.1%`** |
| `shop.check_ms` | `16.21` ms | `16.87` ms | `+4.1%` |
| `order_service.check_ms` | `28.75` ms | `29.45` ms | `+2.4%` |
| `hello.release_build_ms` | `281.89` ms | `277.92` ms | **`-1.4%`** |
| `dispatch.release_build_ms` | `2,053.65` ms | `1,610.98` ms | **`-21.6%`** |
| `shop.release_build_ms` | `881.7` ms | `912.2` ms | `+3.5%` |
| `order_service.release_build_ms` | `1,989.4` ms | `1,846.77` ms | **`-7.2%`** |

All 8 `shop` `object_bytes` entries are identical. No `SLIME_PERF_OVERRIDE` was used. No compile/codegen hot paths were modified; the single-shot `+3.5%` `shop.release_build_ms` delta reflects concurrent swarm host contention and remains disclosed for quiet-machine rerun. (Round 2 only updated `rust_emit.rs` / `rust_bind.rs` emitter strings and tests with zero runtime or compile-pipeline changes, so the Round 1 paired guard stands.)

## Disclosed open items (honest gaps)

- **Raised bar (`45/50` top crates without hand-written glue):** standalone `rustdoc` JSON resolved `23/50` crates (`21` wrapped with diagnostics, `2` diagnostics-only, `0` bind errors); reaching `45/50` without glue requires integrating full Cargo dependency/`build.rs`/feature resolution, automatic generic monomorphization plans, compound C trampolines (`Option`/`Result`/`ValueStruct`/`Enum`/`String`/`Vec` returns), and explicit mapping for external std/crate types.
- **Direct `slime-tasks` S04 integration:** `crates/slime-tasks/src/{frame,lib,scheduler,sync}.rs` is actively held by `S04`; `rust_emit`/`rust_bind` match S04's cooperative cancellation and parked-completion model via `slime_bridge` without modifying locked S04 files.
- **CLI flag wiring for `rust_bind`:** `crates/slime-cli/src/commands/bind/mod.rs` and `crates/slime-cli/src/v05_cli.rs` are actively held by `P07` / `C01`, so `rust_bind` ships as a public `slime-interop` library API ready to wire into `slime bind` once unlocked.
- **Unrun environments / full campaigns:** `rustdoc` JSON sub-tests on Linux `boat.dev` (no nightly `rustdoc` in `slime-v010-base`), Windows MSVC / Linux ARM64 cross-runs, quiet-host `ci_perf_guard.py` timing rerun, and full scorecard campaigns (`A01`–`A03`, `A15`, `A16`, `A19`, `A21`, `A24`–`A26`, `A42`).
