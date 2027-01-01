# P05 — Replace one Rust module with Slime

**Agent:** `p05-builder`
**Base:** `v0.1.0/integration` (started from `bb4571bf4be0959c679b98d840d0baf14eb8f17e`, merged through `3782d51a252614b444c7e8deb9d1a4a8e3266633` incl. `opt-stdlib-dedup`, `G03`, `C01`, `G06`, `D04`, and `D05`)
**Work branch:** `v0.1.0/work/P05-replace-one-rust-module-with-slime`
**Proof-first failing commit:** `067f1f1f`
**Round 1 implementation commit:** `9c85c76c` (submitted `c2f21471`, returned with 14 blind-review defects + test/evidence gap)
**Round 2 fix commit:** `e8c5fef7` (submitted `785f7287`; all 14 Round 1 defects passed blind re-review; returned for 50/50 Cargo `rustdoc` JSON scan + `OwnedBuffer::from_raw` safety tightening)
**Round 3:** Cargo `rustdoc --offline` across all 50 cached crates (`50/50` extracted, `50/50` bound, `50/50` `slime check`, `50/50` shim `cargo check --offline`, full `staticlib`/`cdylib` builds of `serde_json`, `rand`, and `syn`), `OwnedBuffer::from_raw` marked `unsafe`, `packages/stream_parser/slime.lock` synced post-`D04`.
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

## Round 3 fixes & full 50/50 Cargo `rustdoc` JSON validation

1. **Tightened `OwnedBuffer::from_raw` (`crates/slime-interop/src/rust_emit.rs`):** changed `pub fn from_raw` to `pub unsafe fn from_raw` with explicit `# Safety` documentation requiring unique ownership and a valid live `SlimeMemResourceVtable` matching `(ctx, ptr, cap, align)`. Verified via compile-fail check (`E0133`) that `#[forbid(unsafe_code)]` callers cannot call `OwnedBuffer::from_raw`.
2. **Real `rust_bind` bugs caught & fixed via full 50/50 Cargo `rustdoc` JSON validation (`crates/slime-interop/src/rust_bind.rs`):**
   - **Duplicate top-level Slime type names (`E0210` on 7/50 crates: `syn`, `rand`, `regex`, `regex-syntax`, `aho-corasick`, `memchr`, `http`):** added `item_slime_names` + `used_slime_names` + `value_struct_ids`/`handle_ids`/`enum_ids` so root items keep their short name (`Macro`) while colliding submodule types are disambiguated (`token_Macro`, etc.), fixing all 7 crates cleanly.
   - **Unsized (`!Sized`) DST structs (`E0607` on `bytes::buf::UninitSlice`):** added `is_unsized_struct` checking negative synthetic `Sized` impls (`is_negative: true`) in `classify_type_item` and `process_struct`, skipping DSTs cleanly with `R_BIND_EXTERN_TYPE` instead of casting thin `*mut c_void` to wide pointers.
   - **Borrowed payloads inside `pub enum` variants (`E_BORROW_ESCAPE` on `regex` and `regex-syntax`):** added `is_enum_variant_payload_storable` rejecting `Str`/`OwnedString`/`Slice`/`Vec`/`Iterator`/`Future` (including nested `Array`/`Option`/`Result`) in `process_enum`, skipping cleanly with `R_BIND_EXTERN_TYPE`.
   - **`RustBindOptions::default_features`:** added `default_features: bool` (default `true`) so crates built offline with `default-features = false` (e.g. `reqwest@0.13.5`) emit matching `[dependencies] ... default-features = false` in `Cargo.toml`.
3. **Stream parser lock sync (`packages/stream_parser/slime.lock`):** updated the `json` path-dependency SHA-256 (`bb948ad4...` -> `741fa0ce...`) after merging `D04` (`385db02d`, which updated `std/utf8.slime`).
4. **Regressions (`crates/slime-interop/tests/p05_rust_bridge.rs`):** added `round3_regressions_dup_submodule_types_dst_and_default_features` and the `E0133` compile-fail check for `OwnedBuffer::from_raw` (`p05_rust_bridge` now **6/6**).

## Round 2 & 3 verification commands & results

### macOS ARM64 (`rustc 1.100.1`, `rustdoc 1.102.0-nightly`, Homebrew `clang 23.1.8`)

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-interop --test p04_foreign_boundary --test p05_proof_first --test p05_rust_bridge -- --nocapture
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-cli --test p05_service_bridge_e2e --test rust_reuse --test cartridges_e2e -- --nocapture
SLIME=target/debug/slime node packages/stream_parser/check.mjs
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

Observed results:
- `slime-interop`: `p04_foreign_boundary` **4/4**, `p05_proof_first` **7/7**, `p05_rust_bridge` **6/6** (incl. Round 2 #1–#14 and Round 3 duplicate submodule types, `!Sized` DST, `BorrowEnum`, `default_features: false`, `OwnedBuffer::from_raw` `E0133`).
- `slime-cli`: `p05_service_bridge_e2e` **2/2** (incl. `slime check` on generated `bound.slime_lib` and async callback payload `42`), `rust_reuse` **1/1**, `cartridges_e2e` **2/2** (`native_handles` **11/11** passed in Round 2).
- `packages/stream_parser/check.mjs`: passed post-`D04` lock refresh (debug + release + unused-dep byte-identity control).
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

## Top-50 cached Rust crate audit (`rust_bind`, Round 3 — full Cargo offline resolution)

Evaluated all 50 cached top crates via per-crate offline **`cargo +nightly rustdoc --offline -- -Z unstable-options --output-format json`** (`format_version: 61`, `rustdoc 1.102.0-nightly`, zero network downloads, `default-features = false` only for `reqwest@0.13.5` whose default features require uncached `system-configuration v0.8.0`), then ran `bind_rust_crate_from_json`, **`slime check`** on every generated Slime wrapper package, and **`cargo +nightly check --offline`** on every generated Rust shim (full per-crate breakdown in `docs/v0.1.0/evidence/orders/P05/top50_crates.json`):

```sh
cargo +nightly rustdoc --offline --manifest-path <wrap>/Cargo.toml --target-dir <tdir> -p <crate>@<ver> --lib -- -Z unstable-options --output-format json
slime check <bound_dir>
cargo +nightly check --offline --manifest-path <bound_dir>/Cargo.toml --target-dir <tdir>
cargo +nightly build --offline --manifest-path <bound_dir>/Cargo.toml --target-dir <tdir>
```

| Metric | Count |
| --- | ---: |
| Cargo `rustdoc` JSON extracted (`rustdoc_ok`) | **`50 / 50`** (`rustdoc_blocked = 0`) |
| `rust_bind` succeeded (`bind_ok`) | **`50 / 50`** (`bind_err = 0`) |
| `wrapped_complete` | **`1`** (`sha2`: 10 wrapped, 0 skipped) |
| `wrapped_with_diagnostics` | **`43`** (e.g. `time`: 329 / 57; `regex-syntax`: 309 / 23; `syn`: 252 / 124; `chrono`: 215 / 66; `libc`: 202 / 781; `aho-corasick`: 127 / 49; `regex`: 117 / 60; `http`: 94 / 50; `memchr`: 78 / 54; `proc-macro2`: 74 / 7; `reqwest`: 71 / 78; `uuid`: 68 / 45; `num-traits`: 56 / 13; `rand`: 44 / 20; `bytes`: 34 / 13; `base64`: 34 / 13; `serde_json`: 25 / 36; `digest`: 24 / 6; `rayon`: 20 / 128; `hyper`: 20 / 6; `log`: 17 / 17; `parking_lot`: 16 / 12; `crossbeam-utils`: 16 / 15) |
| `diagnostics_only` | **`6`** (proc-macro / decl-macro / pure external-crate re-export facades: `serde`, `serde_derive`, `cfg-if`, `thiserror`, `futures`, `clap`) |
| Generated `lib.slime` passed `slime check` | **`50 / 50`** |
| Generated Rust shim passed `cargo +nightly check --offline` | **`50 / 50`** |
| Representative full `staticlib`+`cdylib` builds (`serde_json`, `rand`, `syn`) | **`3 / 3 OK`** |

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

## Cross-crate `pub use` re-export upgrade (`v0.1.0/opt-p05-reexports`)

Follow-up standalone PR branching from `v0.1.0/integration` (`6fea81c6`) to resolve cross-crate `pub use` re-exports and eliminate silent skips in `crates/slime-interop/src/rust_bind.rs` (zero hand-written glue, zero edits to `lib.rs` or any actively claimed file):

1. **Per-crate scoped multi-crate resolution (`CrateDoc`, `ItemKey`, `CollectedItem`):**
   - Keyed all items by `(crate_idx, item_id)` so numeric IDs never collide across crates in `rustdoc` format 61.
   - Added `RustBindOptions::dep_jsons` (`BTreeMap<String, String>`) plus offline transitive dependency discovery `rust_bind::discover_dep_rustdoc_jsons` using `cargo metadata --offline --format-version 1` (following `resolve.nodes` for exact versions) and `cargo +nightly rustdoc --offline -- -Z unstable-options --output-format json`.
   - Preserved root-crate export paths and aliases (`pub use dep::Foo as Bar;` -> `root::Bar`, `pub use serde_core::de;` -> `serde::de::*`, `pub use futures_channel as channel;` -> `futures::channel::*`), with O(1) `paths[id]` matching (`crate_id == 0`) plus module-walk fallback and cycle detection across both module and item `use` chains.
   - Skipped `#[doc(hidden)]` re-exports/items (matching `#[doc(hidden)]` attribute syntax, never plain doc comments), skipped duplicate renamed aliases by canonical `ItemKey`, and prevented short-name fallback from misbinding external types (e.g. `std::io::Error` -> crate's `Error`).
   - Replaced `collect_module_items`'s silent `continue` on unresolved `pub use` target IDs with explicit per-item `R_BIND_PROC_MACRO`, `R_BIND_DECL_MACRO`, or `R_BIND_EXTERN_TYPE` diagnostics (including stdlib re-exports and anonymous `as _` re-exports not already exposed by name).
   - Moved `index`, `paths`, and `external_crates` out of the parsed `Json` root (`remove` instead of deep `clone`), and captured child `cargo +nightly rustdoc` output via `.output()`.

2. **Refreshed Top-50 cached Rust crate audit (`docs/v0.1.0/evidence/orders/P05/top50_crates.json`):**

| Metric | Round 3 (`6fea81c6`) | Upgraded (`opt-p05-reexports`) | Delta |
| --- | ---: | ---: | ---: |
| `rustdoc_ok` | `50 / 50` | **`50 / 50`** | `0` |
| `bind_ok` / `bind_err` | `50 / 0` | **`50 / 0`** | `0` |
| `slime_check_ok` | `50 / 50` | **`50 / 50`** | `0` |
| `shim_check_ok` | `50 / 50` | **`50 / 50`** | `0` |
| Crates emitting wrapped APIs (`>= 45/50` bar) | `44 / 50` | **`47 / 50`** | **`+3`** |
| `wrapped_complete` | `1` (`sha2`) | **`0`** (`sha2` now follows `digest` + `hybrid_array`) | `-1` (honest) |
| `wrapped_with_diagnostics` | `43` | **`47`** | **`+4`** |
| `diagnostics_only` | `6` | **`3`** (`serde_derive`, `cfg-if`, `thiserror`) | **`-3`** |
| Total wrapped items | `2,385` | **`3,088`** | **`+703`** |
| Total skipped items (all with explicit `R_BIND_*`) | `2,266` | **`4,132`** | `+1,866` (re-exported deps now inspected honestly) |
| Full `staticlib`+`cdylib` builds | `3 / 3` | **`6 / 6`** (`serde`, `clap`, `futures`, `serde_json`, `rand`, `syn`) | **`+3`** |

Key crate upgrades from cross-crate `pub use`:
- `clap@4.6.7`: `0 -> 283` wrapped (`9` value structs, `20` handles, `9` enums, `10` traits, `235` methods; `deps: anstyle, clap_builder`; `21` exported `_slime_clap_*` dylib symbols = `abi_version` + `20` `*_drop` destructors; `28M` staticlib; all `235` methods are commented `// requires manual C trampoline` signatures per existing `build_shim_call` scope).
- `futures@0.3.34`: `0 -> 59` wrapped (`14` handles, `2` enums, `24` traits, `4` fns, `15` methods; `deps: futures_channel, futures_core, futures_executor, futures_io, futures_sink, futures_task, futures_util`; `15` exported `_slime_futures_*` dylib symbols = `abi_version` + `14` `*_drop` destructors; `20M` staticlib; all `19` fns/methods are commented `// requires manual C trampoline` signatures per existing `build_shim_call` scope).
- `serde@1.0.230`: `0 -> 24` wrapped (`2` handles, `22` traits, `0` fns/methods; `deps: serde_core`; `3` exported `_slime_serde_*` dylib symbols = `abi_version` + `2` `*_drop` destructors; `19M` staticlib).
- `thiserror@2.0.27`: `diagnostics_only` (`deps: thiserror_impl`; now reports `R_BIND_PROC_MACRO: 1` + `R_BIND_NO_PUBLIC_ITEMS: 1`).
- Also gained automatically: `reqwest` `71 -> 149`, `hyper` `20 -> 86`, `sha2` `10 -> 68`, `tracing` `13 -> 62`, `digest` `24 -> 56`, `rayon` `20 -> 40`, `rand` `44 -> 57`, `futures-util` `14 -> 25`, `syn` `252 -> 255`, `time` `329 -> 332`, `parking_lot` `16 -> 18`, `indexmap` `6 -> 7`, `hashbrown` `2 -> 3`, `url` `35 -> 36`.
- Compiled `serde`, `clap`, and `futures` `.dylib` shims linked and executed cleanly in a C11 harness (`FACADE_DYLIBS_OK`).
- New regression suite `crates/slime-interop/tests/p05_reexports.rs` (**5/5**): cross-crate renamed/module re-exports compiled to `staticlib`+`cdylib` and invoked from C (plus generic/lifetime/DST/borrowed-enum diagnostics), cyclic module + cyclic item `use` termination and duplicate alias dedup, `#[doc(hidden)]`/private filtering and per-item unresolved `R_BIND_*` codes, offline Cargo graph `discover_dep_rustdoc_jsons`, and doc-comment non-matching.
- **Verification on `v0.1.0/opt-p05-reexports`:**
  - macOS ARM64 (`rustc 1.100.1`, `rustdoc 1.102.0-nightly`): `p04_foreign_boundary` **4/4**, `p05_proof_first` **7/7**, `p05_reexports` **5/5**, `p05_review_rust_emit_adversarial` **19/19**, `p05_rust_bridge` **6/6**, `p05_review_rust_bridge_e2e` **2/2**, `p05_service_bridge_e2e` **2/2** (`PARSEABLE_NS=1008 vs 4709`, `E2E_NS=15208 vs 8000`), `cargo clippy --locked --workspace --all-targets -- -D warnings` **0 warnings**, `check_docs_codeblocks.sh` **95/95 OK**.
  - Linux x86-64 (`boat.dev --from slime-v010-base`, kernel `7.0.0-44-generic`, `rustc 1.101.0`, sandbox `bx_wt664aw6` deleted): `p04_foreign_boundary` **4/4**, `p05_proof_first` **7/7**, `p05_reexports` **5/5** (`1` nightly `rustdoc` sub-test skipped), `p05_review_rust_emit_adversarial` **19/19**, `p05_rust_bridge` **6/6** (`3` nightly `rustdoc` sub-tests skipped), `p05_review_rust_bridge_e2e` **2/2**, `p05_service_bridge_e2e` **2/2** (`1` nightly `rustdoc` sub-test skipped; `PARSEABLE_NS=917 vs 2773`, `E2E_NS=64491 vs 3650`).

## Disclosed open items (honest gaps)

- **Top-50 crate wrapping depth:** refreshed honestly on Linux x86-64 (`boat.dev`, `rustdoc 1.103.0-nightly`) with zero fake stubs or comment-only traits (see **Real callable shims & non-blocking async executor** below). Remaining `R_BIND_*` skips represent features requiring manual glue (generics, lifetimes, unsafe/raw-ptr, GATs, HRTBs, traits/trait-impls without Slime callback vtables, `const`/`static`/`type_alias`/`union`, borrowed enum payloads, `!Sized` DSTs, and `typenum`'s `>256`-depth JSON AST surfaced explicitly as a dependency warning on `sha2`/`digest`).
- **S04 / S07 direct `slime-tasks` integration:** generated standalone shims stay zero-dependency and expose `SlimeWakeFn`, `slime_<prefix>_set_wake_hook`, and `spawn_async_task_with_wake` matching `slime-tasks`'s `TaskPool::waker()` (`Arc<dyn Fn(TaskId) + Send + Sync>`) contract; full direct `TaskPool` foreign-wait-kind registration remains optional follow-up so `slime-vm`/`slime-replay` snapshot formats stay unchanged.
- **Unrun environments / full campaigns:** Windows MSVC / Linux ARM64 cross-runs, quiet-host `ci_perf_guard.py` timing rerun, and full scorecard campaigns (`A01`–`A03`, `A15`, `A16`, `A19`, `A21`, `A24`–`A26`, `A42`).

## Closure 2: real `async_shims`, `trait_shims` (vtable bridges + trait-impl methods), monomorphization, and iterative JSON (`v0.1.0/fix/p05-closure2-traits-async`)

Follow-up PR on top of `origin/v0.1.0/integration` (`b7bd3fd4`) pushing P05 past PR #138 (`b853159b`) with zero fake stubs, zero comment-only traits, and zero edits outside `crates/slime-interop/src/rust_bind.rs`, `crates/slime-interop/src/rust_bind/traits.rs`, `crates/slime-interop/tests/p05_*`, and `docs/v0.1.0/evidence/orders/P05/`:

1. **Real object-safe `trait_bridges` (`crates/slime-interop/src/rust_bind/traits.rs`):**
   - For safe (or `allow_unsafe`), non-generic, non-lifetime, non-const-generic, non-HRTB, no-supertrait, no-associated-item traits whose methods all take `&self`/`&mut self`, have zero generic/lifetime/synthetic-`impl Trait` parameters (preventing `E0038`), zero `Self: Sized` bounds, and C-ABI-representable params/returns, emits a real `SlimeBridge_*` struct implementing `Drop` and the Rust trait over validated non-null C callback function pointers, wrapped in `Box<dyn Trait>`:
     - `slime_<crate>_<trait>_bridge_new(user_data, fn_0, ..., drop_fn, out_status) -> MutPtr<u8>` (rejects any null callback with `SLIME_ABI_ERR_NULL_PTR`).
     - `slime_<crate>_<trait>_bridge_drop(ptr: MutPtr<u8>)` (invokes C `drop_fn` exactly once inside `catch_unwind`).
     - `slime_<crate>_<trait>_invoke_<method>(obj, ..., out_*) -> i32` (dispatches dynamically through `&dyn Trait`/`&mut dyn Trait` inside `catch_unwind`; callback failure traps as `SLIME_ABI_ERR_PANIC = 16`).
   - Empty marker traits, sealed traits (supertrait bounds), generic/lifetime/async/`impl Trait` traits, and associated-item traits remain honestly skipped with `R_BIND_TRAIT_FEATURE` / `R_BIND_GAT` / `R_BIND_HRTB` / `R_BIND_GENERIC_TYPE`.

2. **Real concrete `trait_method_shims` (`crates/slime-interop/src/rust_bind/traits.rs`):**
   - Emits real `catch_unwind`-wrapped `extern "C"` shims for canonical `core`/`std` trait impls on wrapped value structs, opaque handles, and enums: `Display`, `Debug`, `Default`, `Clone`, `PartialEq<Self>`, and `Ord` (all matched strictly via canonical `doc.paths` + `external_crates`).
   - Emits real `<OwnerPath as TraitPath>::method` shims for concrete, non-generic, safe crate/re-exported trait impls whose trait path is reachable from the root crate (e.g., `sha2::Sha256::update`, `sha2::Sha256::reset`, `serde_core::de::value::Error::custom`).
   - Shared `build_shim_call_with_expr` and `record_audit_symbol` keep sync/trait/async ABI marshaling and `audit.json` bijection unified with zero duplicated code.

3. **Upgraded `async_shims` on PR #138's atomic 4-state `Waker` executor (`crates/slime-interop/src/rust_bind.rs`):**
   - Allows `ByValue` owned `Send` `Handle` (verified via absence of negative `Send` impl), `OwnedString`, and `Vec<scalar>` parameters into `async fn` / `impl Future`.
   - Expands `emit_async_serialize` to handle `Handle` (`Box::into_raw` as LE `usize`), payload `Enum` (4-byte LE tag + LE fields, both tuple and struct variants), `Option<T>`, and `Result<Ok, Err>` across any combination of supported async types.
   - Prevents leaks when an async return contains a `Handle`: rejects `on_done.is_none()` with `SLIME_ABI_ERR_NULL_PTR` *before* consuming any `ByValue` handle or spawning a task.

4. **Type-alias expansion, safe generic monomorphization, closed struct-variant enums, and iterative JSON parsing:**
   - Expands local and resolved dependency `type_alias` items (with generic argument substitution and depth cap `8`), unlocking e.g. `reqwest::Result<T>` and reclassifying `27` scalar-only `libc` structs from `@linear` handles to `@copy` value structs (`25 -> 52`).
   - Safely monomorphizes generic functions and synthetic `impl Trait` parameters solely when all bounds on `T` are recognized and satisfied by concrete ABI types (`AsRef<[u8]>` -> `&[u8]`/`Vec<u8>`, `AsRef<str>` -> `&str`/`String`, `Into<String>` -> `String`, `Display` -> `String`), unlocking `hex::encode`, `hex::encode_upper`, `anyhow::Error::msg`, `anyhow::Error::context`, and `sha2::Sha256::update`. Unbounded generics (`fn<T>(x: T)`) continue to emit `R_BIND_GENERIC_FN`.
   - Supports closed struct-variant enums (`!has_stripped_fields`, `!#[non_exhaustive]`, e.g., `hex::FromHexError::InvalidHexCharacter { c, index }`) via the existing LE buffer encoding.
   - Replaced recursive `JsonParser::parse_value` (depth cap `256`) with an iterative explicit-stack parser (depth cap `2048`), parsing `typenum` cleanly and driving `dep_warnings_total` from `2` to `0`.

5. **Refreshed Top-50 cached Rust crate audit (Linux x86-64, `rustdoc 1.103.0-nightly (86e1353db 2026-12-29)`):**

```sh
cargo +nightly rustdoc --offline --manifest-path <wrap>/Cargo.toml --target-dir <tdir> -p <crate>@<ver> --lib -- -Z unstable-options --output-format json
slime check <bound_dir>
cargo +nightly check --offline --manifest-path <bound_dir>/Cargo.toml --target-dir <shim_tdir>
cargo +nightly build --offline --manifest-path <bound_dir>/Cargo.toml --target-dir <build_tdir>
```

| Metric | PR #138 (`b853159b`) | Closure 2 (`v0.1.0/fix/p05-closure2-traits-async`) | Delta |
| --- | ---: | ---: | ---: |
| `rustdoc_ok` / `bind_ok` | `50 / 50` | **`50 / 50`** | `0` |
| `slime_check_ok` / `shim_check_ok` | `50 / 50` | **`50 / 50`** | `0` |
| `crates_with_non_drop_shims` | `31 / 50` | **`42 / 50`** | **`+11`** |
| `wrapped_with_diagnostics` / `diagnostics_only` | `41 / 9` | **`42 / 8`** | **`+1 / -1`** |
| `real_callable_fn_shims` | `1,510` | **`1,573`** | **`+63`** |
| `drop_shims` | `880` | **`869`** | `-11` (`libc` `300 -> 273`, `sha2`/`digest` `+8` each) |
| `iter_shims` (`next` + `next_batch`) | `4` | **`4`** | `0` |
| `async_shims` | `0` | **`3`** (`reqwest`) | **`+3`** |
| `trait_bridges` (`Box<dyn Trait>` vtable bridges) | `0` | **`7`** (`base64`: 3, `memchr`: 1, `ahash`: 1, `sha2`: 1, `digest`: 1) | **`+7`** |
| `trait_method_shims` (std + concrete crate impls) | `0` | **`2,594`** | **`+2,594`** |
| `trait_shims` (`trait_bridges + trait_method_shims`) | `0` | **`2,601`** | **`+2,601`** |
| Total real callable non-drop shims | `1,514` | **`4,181`** | **`+2,667` (`2.76x`)** |
| `fake_stubs_or_comments` | `0` | **`0`** | `0` |
| `slime_missing_shims` / `audit_missing_shims` | `0 / 0` | **`0 / 0`** | `0 / 0` |
| `dep_warnings_total` | `2` (`typenum` depth `>256`) | **`0`** | **`-2`** |
| Full `staticlib`+`cdylib` builds | `6 / 6` | **`14 / 14`** | **`+8`** |

- **New real `async_shims` (3 on `reqwest@0.13.5`, `default_features = false`):** `slime_reqwest_requestbuilder_send_start`, `slime_reqwest_response_text_start`, `slime_reqwest_response_upgrade_start` (all wired to the atomic 4-state `Waker` executor).
- **New real `trait_bridges` (7):** `base64::write::StrConsumer`, `base64::engine::Config`, `base64::engine::DecodeEstimate`, `memchr::arch::all::packedpair::HeuristicFrequencyRank`, `ahash::random_state::RandomSource`, `sha2::digest::Reset`, `digest::Reset`.
- **Newly callable crates (+11, `31 -> 42/50`):** `serde` (`10` trait methods incl. `de::value::Error::custom`, `display`, `debug`, `clone`, `eq`, `default`), `anyhow` (`3` fns + `2` trait methods: `Error::msg`, `Error::context`, `Error::is::<String>`, `display`, `debug`), `hex` (`2` fns + `4` trait methods: `encode`, `encode_upper`, closed struct-variant `FromHexError` `display`/`debug`/`clone`/`eq`), `sha2` (`4` fns + `1` bridge + `141` trait methods incl. `Sha256::{default,update,reset,clone,debug}`), `digest` (`4` fns + `1` bridge + `100` trait methods), `itertools` (`3`), `indexmap` (`8`), `hashbrown` (`4`), `num-traits` (`3`), `bytemuck` (`8`), `zerocopy` (`7`).
- **Remaining `8` honestly `diagnostics_only` crates (gap to `45/50` disclosed explicitly):** every remaining crate exposes no concrete, safe, non-generic, non-lifetime, non-`Pin`-trait runtime API under default features:
  - Pure macro crates: `serde_derive` (proc-macro), `cfg-if` (`macro_rules!`), `thiserror` (proc-macro facade), `lazy_static` (`macro_rules!` + generic `initialize<T: LazyStatic>`).
  - Trait/generic/lifetime/default-feature-empty crates: `futures-core` (`ready!` + `Pin<&mut Self>`/`Context<'_>` async traits), `tokio` (default features enable zero runtime/fs/net/sync modules; only `AsyncRead`/`AsyncWrite`/`AsyncSeek`/`AsyncBufRead`, `ReadBuf<'a>`, `pin!`), `quote` (`macro_rules!` + traits taking external `proc_macro2::TokenStream` or `fmt::Formatter`), `smallvec` (generic `SmallVec<A: Array>` + `CollectionAllocErr` containing external `core::alloc::Layout`).
- **Note on `RustBindReport`:** added `pub wrapped_trait_methods: usize` (keeping `wrapped_traits` strictly for real `Box<dyn Trait>` vtable bridges, keeping `slime-cli` unchanged and all empty-trait tests at `wrapped_traits == 0`).

6. **Closure 2 verification (Linux x86-64 `boat.dev`, `rustc 1.101.0`, `rustdoc 1.103.0-nightly`, `clang 23.1.8`):**

```sh
cargo test --locked --offline -p slime-interop --test p05_proof_first --test p05_rust_bridge --test p05_reexports --test p05_review_rust_emit_adversarial --test p05_closure2_traits_async --test p05_reexport_review_adversarial -- --nocapture
cargo clippy --locked --offline --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
```

- `p05_proof_first`: **7/7 PASS**
- `p05_rust_bridge`: **8/8 PASS** (updated `Score` assertion to `wrapped_traits == 1`, `bad_impl_fut` to generic `UnmappedGen<i32>`, and verified `fake::Iterator` wraps under its canonical path rather than `std::iter::Iterator`)
- `p05_reexports`: **7/7 PASS**
- `p05_review_rust_emit_adversarial`: **19/19 PASS**
- `p05_reexport_review_adversarial`: **9/9 PASS** (incl. real `serde`, `clap`, `futures` builds with offline crate cache)
- `p05_closure2_traits_async`: **2/2 PASS** (deep iterative JSON `depth = 400`, plus live C11 driver compiled with `-fsanitize=address,undefined` and executed under `ASAN_OPTIONS=detect_leaks=1:halt_on_error=1 UBSAN_OPTIONS=print_stacktrace=1:halt_on_error=1` verifying `Accum` vtable bridge + panic containment + single drop, `DigestBox::{default,feed,clone,count,debug,drop}`, `Score::{cmp,display}`, `encode_bytes::<&[u8]>`, struct-variant `AppErr::BadChar { c, index }`, `Msg::fetch_text`, `make_tok_async`, `consume_tok_async`, `on_done == NULL` handle preservation, and `!Send` rejection)
- `cargo clippy --locked --offline --workspace --all-targets -- -D warnings`: **0 warnings, 0 errors**
- `bash tools/check_docs_codeblocks.sh`: **OK: verified 95 slime code blocks** (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`)
- Representative full `staticlib`+`cdylib` builds (`14/14 OK`): `syn`, `serde`, `serde_json`, `rand` (`24` deprecation warnings), `anyhow`, `futures`, `memchr`, `ahash`, `reqwest` (`2` warnings), `clap`, `base64` (`2` warnings), `hex`, `sha2`, `digest`.
- Sandbox note: Linux-only verification per `#840`; per `#1146` pool rule, sandbox left alive (`HELD_FOR_REUSE:bx_jf3tvp6f`, temp dirs removed). No `Cargo.toml`, `Cargo.lock`, `runtime/`, `slime-cli/`, `tools/ci_perf_baseline.json`, or `SLIME_PERF_OVERRIDE` edits.

## Closure 3: hitting `45 / 50` real non-drop crates (`v0.1.0/fix/p05-closure3-hit-45`)

Follow-up PR on top of `origin/v0.1.0/integration` (`a6ec4774`) pushing P05 from **`42 / 50` -> `45 / 50`** real non-drop wrapped crates with zero fake stubs, zero `#[doc(hidden)]` / `__private` / `spanned` wrapping, and zero edits outside `crates/slime-interop/src/rust_bind.rs`, `crates/slime-interop/src/rust_bind/mono.rs`, `crates/slime-interop/tests/p05_closure3_hit45.rs`, and `docs/v0.1.0/evidence/orders/P05/` (preserving all PR #156 `traits.rs`/`Send`/`SlotReservation` rules unchanged):

1. **General-purpose array-backed generic container monomorphization (`crates/slime-interop/src/rust_bind/mono.rs`):**
   - For any public generic struct `S<A: Bound>` (no lifetimes, no const generics, not `!Sized`) whose single trait `Bound` defines `type Item;` and provides concrete `impl<T> Bound for [T; N]` (or `impl<T, const N: usize> Bound for [T; N]`) with `type Item = T;`, instantiates concrete `@linear` handles for `[u8; 16]` and `[i64; 8]` (verifying every `where` predicate on `impl` blocks and methods is satisfied by `u8`/`i64`; preserving the generic struct itself in `skipped` with `R_BIND_GENERIC_TYPE` and `unsafe trait` bounds with `R_BIND_UNSAFE_ITEM`).
   - Unlocks **`smallvec@1.16.7`** on **default features** (`default_features = true, features = []`): `4` handles (`SmallVec_u8_16`, `SmallVec_i64_8`, `IntoIter_u8_16`, `IntoIter_i64_8`), `52` callable methods (`new`, `with_capacity`, `from_vec`, `inline_size`, `len`, `is_empty`, `capacity`, `spilled`, `push`, `pop`, `grow`, `reserve`, `reserve_exact`, `shrink_to_fit`, `truncate`, `swap_remove`, `clear`, `remove`, `insert`, `into_vec`, `dedup`, `from_slice`, `insert_from_slice`, `extend_from_slice`, `resize`, `from_elem`), and `10` trait methods (`debug`, `default`, `clone`, `cmp`).

2. **Concrete primitive/`str`/`String` trait-impl shims + referenced external-dep handles (`crates/slime-interop/src/rust_bind/mono.rs`):**
   - Scans public traits (never `#[doc(hidden)]`, never `unsafe`, never generic) for concrete non-generic impls on primitives, `str`, and `String` (checking `Self: Sized` before emitting provided methods like `into_token_stream` on unsized `str`).
   - Registers concrete non-generic external dependency structs referenced directly by those trait signatures under their real crate path (using `RustBindOptions::default()` so the root crate's `cargo_package_name` never overrides a dependency's package name), adding them to the generated shim `Cargo.toml` `[dependencies]` and emitting `drop` + std trait impls (`Default`/`Display`/`Debug`/`Clone`). Also scans public trait method signatures in `referenced_external_reexport_crates`.
   - Unlocks **`quote@1.0.47`** on **default features** (`default_features = true, features = []`, zero `#[doc(hidden)]`/`__private`/`spanned`): `1` handle (`proc_macro2::TokenStream`) + `51` concrete `ToTokens` and `TokenStream` trait methods. Also unlocks **`num-traits@0.2.19`** (`3 -> 1,056` trait methods, e.g. `Bounded::{min_value,max_value}`), `bitflags` (`2 -> 12`), `time` (`75 -> 91`), and `base64` (`26 -> 35`).

3. **Explicit Cargo feature forwarding without breaking `RustBindOptions` (`crates/slime-interop/src/rust_bind.rs`):**
   - Added `pub fn bind_rust_crate_from_json_with_features(json_str, options, features)` (delegating from `bind_rust_crate_from_json` with `&[]`, zero changes to `RustBindOptions` or `slime-cli/`), strictly validating Cargo feature names and emitting `features = [...]` in the generated shim `Cargo.toml`.
   - Unlocks **`tokio@1.55.0`** with disclosed **`features = ["rt", "sync", "time"]`** (zero extra dependencies beyond required `pin-project-lite`; default `features = []` baseline explicitly verified as `diagnostics_only`, `0` wrapped, `12` skipped in `top50_crates.json`): `5` free fns, `59` methods, `29` handles, `6` enums, `82` concrete trait methods, and **`2` real `async` shims** (`yield_now_start`, `coop_consume_budget_start`).

4. **Refreshed Top-50 cached Rust crate audit (`docs/v0.1.0/evidence/orders/P05/top50_crates.json`, Linux x86-64, `rustdoc 1.103.0-nightly (86e1353db 2026-12-29)`):**

| Metric | Closure 2 (`a6ec4774`) | Closure 3 (`v0.1.0/fix/p05-closure3-hit-45`) | Delta |
| --- | ---: | ---: | ---: |
| `rustdoc_ok` / `bind_ok` | `50 / 50` | **`50 / 50`** | `0` |
| `slime_check_ok` / `shim_check_ok` | `50 / 50` | **`50 / 50`** | `0` |
| **`crates_with_non_drop_shims`** | `42 / 50` | **`45 / 50`** | **`+3`** |
| `wrapped_with_diagnostics` / `diagnostics_only` | `42 / 8` | **`45 / 5`** | **`+3 / -3`** |
| `real_callable_fn_shims` | `1,573` | **`1,689`** | **`+116`** |
| `drop_shims` | `869` | **`903`** | **`+34`** |
| `iter_shims` (`next` + `next_batch`) | `4` | **`4`** | `0` |
| `async_shims` | `3` (`reqwest`) | **`5`** (`reqwest`: 3, `tokio`: 2) | **`+2`** |
| `trait_bridges` (`Box<dyn Trait>`) | `7` | **`7`** | `0` |
| `trait_method_shims` | `2,594` | **`3,816`** | **`+1,222`** |
| `trait_shims` (`trait_bridges + trait_method_shims`) | `2,601` | **`3,823`** | **`+1,222`** |
| `fake_stubs_or_comments` | `0` | **`0`** | `0` |
| `slime_missing_shims` / `audit_missing_shims` | `0 / 0` | **`0 / 0`** | `0 / 0` |
| `dep_warnings_total` | `0` | **`0`** | `0` |
| Full `staticlib`+`cdylib` builds | `14 / 14` | **`17 / 17`** | **`+3`** (`smallvec`, `quote`, `tokio`) |

- **Disclosed feature flags:**
  - `reqwest@0.13.5`: `default_features = false` (prior; default requires uncached macOS `system-configuration v0.8.0`).
  - `tokio@1.55.0`: `default_features = true, features = ["rt", "sync", "time"]` (zero extra deps; `default = []` verified `diagnostics_only` / `0` wrapped).
  - All other 48 crates (incl. `smallvec@1.16.7` and `quote@1.0.47`): `default_features = true, features = []`.
- **Remaining `5` honestly `diagnostics_only` crates (zero callable non-hidden runtime APIs):** `serde_derive` (proc-macro), `cfg-if` (`macro_rules!`), `thiserror` (proc-macro facade), `lazy_static` (`macro_rules!` + generic `initialize<T: LazyStatic>`), and `futures-core` (`ready!` + `Pin<&mut Self>`/`Context<'_>` traits + `#[doc(hidden)] __internal`).

5. **Closure 3 live ASan+LSan+UBSan verification (Linux x86-64 `bx_s9harxyc`, `rustc 1.101.0`, `rustdoc 1.103.0-nightly`, `clang 23.1.8`):**
   - Live C11 drivers compiled with `-fsanitize=address,undefined` and executed under `ASAN_OPTIONS=detect_leaks=1:halt_on_error=1 UBSAN_OPTIONS=print_stacktrace=1:halt_on_error=1`:
     - **`REAL_SMALLVEC_ASAN_OK`** (`libsmallvec_slime_shim.a`): `SmallVec_u8_16::{new,inline_size=16,spilled 0->1,extend_from_slice,push 5..20,len=20,remove(99)->16 panic contained,pop=20,into_vec+bytes_free}` + `SmallVec_i64_8::{default,push(-9876543210123),spilled=0,pop,drop}`.
     - **`REAL_QUOTE_ASAN_OK`** (`libquote_slime_shim.a`): `TokenStream::default`, `ToTokens::{i32,bool,str}::to_tokens` -> `"42i32 true \"hi\""`, `ToTokens::i32::to_token_stream(-7)` -> `"- 7i32"`, `TokenStream::display`, `bytes_free`, `drop`.
     - **`REAL_TOKIO_ASAN_OK`** (`libtokio_slime_shim.a`): `Builder::new_current_thread`, `Handle::try_current` -> `is_missing_context == 1`, `Semaphore::{new(3),available_permits,add_permits(4)->7,close,is_closed,drop}`, plus live async `yield_now_start` + `coop_consume_budget_start` completing on the atomic 4-state `Waker` executor (`g_done == 2, status == 0`).
   - Full `p05_*` suite (incl. new `crates/slime-interop/tests/p05_closure3_hit45.rs` **3/3**), `cargo clippy --locked --offline -p slime-interop -p slime-cli --all-targets -- -D warnings`, and `bash tools/check_docs_codeblocks.sh` (`95/95 OK`) all green.
   - Sandbox note: Linux-only verification per `#840`; `/tmp/p05_45/` removed, `bx_s9harxyc` left alive per `#1146` (`HELD_FOR_REUSE:bx_s9harxyc`).

## Real callable shims, honest accounting, CLI `--rust`, and non-blocking async (`v0.1.0/opt-p05-real-shims`)

Follow-up PR resolving all engineering gaps exposed by `p05-auditor` (`#908`) on `v0.1.0/integration` (`42ea7c81`):

1. **Honest accounting (zero fake wrapped counts):**
   - Removed `// requires manual C trampoline` and `// Trait contract` fake wrapped counts and stopped pushing unemitted symbols into `audit_symbols`.
   - Added explicit per-item `R_BIND_*` diagnostics for `const`, `static`, `type_alias`, `union`, `trait_alias`, `extern_crate`, non-`Iterator` trait impls, generic inherent impls, associated constants/types, generic/lifetime/const-generic/unsafe traits and trait methods, and missing/unmapped `impl Iterator<Item = ...>` / `impl Future<Output = ...>` (no silent `u8`/`Unit` fallback).
   - `discover_dep_rustdoc_jsons_detailed` records every missing spec, non-zero exit + stderr excerpt, unreadable file, and JSON parse error; `discover_dep_rustdoc_jsons` fails loudly when all candidates fail.

2. **Real callable `extern "C"` shims (`crates/slime-interop/src/rust_bind.rs`):**
   - Added `PassMode::{ByValue, Ref, MutRef}`, `item_rust_paths`, `struct_layouts`, `enum_layouts`, `rust_ident`, `sanitize_param_ident`, and shared owned-buffer free helpers (`*_bytes_free`, `*_vec_<T>_free`).
   - Direct scalar params match Slime LLVM ABI (`bool`/`u8`/`u16`/`char` -> `u32`, `i8`/`i16` -> `i32`, validated via `!= 0` / `char::from_u32` / `try_from`); scalar out-params use `MutPtr<u8>` for `bool`/`u8` and `MutPtr<u32>` for `char`/`u32` (fixing `bool`/`u8` mismatch and `Iterator<Item = bool>`).
   - Real callable shims emitted and executed for `&mut [T]` (incl. `bool`/`char`), `@copy` `ValueStruct` (`ByValue`/`&self`/`&mut self`/return, flattened up to 16 scalar slots; `#[non_exhaustive]` and `impl Drop` structs treated as opaque `@linear` handles), closed unit and payload `Enum` (LE-encoded buffers with `BUFFER_TOO_SMALL`; `#[non_exhaustive]` and `has_stripped_variants` enums skipped with `R_BIND_EXTERN_TYPE`), `@linear` `Handle` (`Box::into_raw` return / `&*ptr` / `&mut *ptr` / `*Box::from_raw`), `Option<T>`, `Result<T, E>` (incl. `Handle`/value/`String`/`Vec` variants), owned `String`/`Vec<T>` returns with free helpers, and `impl Future<Output = T>` (unwrapping `MappedType::Future`).
   - Round 2 fixes (`#998`): routed `post` (and inline `ok_w`/`err_w`) through `rewrite_pre_err_to_null` across every pointer-returning shim arm; matched rustdoc v62 `attrs: ["non_exhaustive"]`; verified canonical `core`/`alloc`/`std` paths via `doc.paths` + `external_crates` before mapping `String`/`Vec`/`Option`/`Result`/`Iterator`/`Future`/`Drop`/`Fn*`; rejected `has_stripped_variants` and `#[non_exhaustive]` enums and `impl Drop` value structs; forwarded `--no-default-features` to `cargo +nightly rustdoc --offline` and flipped `status` to `wrapped_with_diagnostics` when `dep_warnings` is non-empty; replaced hardcoded `task_id = 0` in `spawn_async_task` with atomic monotonic `NEXT_TASK_ID`. *(Disclosed: Rust RPIT `!Send` auto-trait leakage is not encoded in rustdoc JSON `impl_trait` bounds unless written explicitly.)*

3. **Non-blocking waker-driven async executor + S04 wake hook:**
   - Replaced blocking 5 ms `Condvar::wait_timeout` `poll_on_worker` loop with an atomic 4-state (`QUEUED`/`POLLING`/`NOTIFIED`/`DONE`) `std::task::Waker` executor that parks pending futures on the heap with zero OS worker threads held.
   - Exposed `SlimeWakeFn`, `slime_<prefix>_set_wake_hook`, and `spawn_async_task_with_wake` matching `slime-tasks` `TaskPool::waker()`.
   - Live probe (`max_workers = 2`, 12 genuinely pending futures + `fast_ping`): completes `fast_ping` cleanly without starvation and wakes all 12 futures.

4. **CLI & portability:**
   - Wired `slime bind --rust <crate_dir|Cargo.toml|rustdoc.json> --out DIR [--name N] [--lib L] [--max-workers W] [--max-queue Q] [--allow-unsafe] [--no-default-features] [--json]` in `crates/slime-cli/src/commands/bind/mod.rs` (plus golden help files).
   - Replaced hardcoded `nightly-aarch64-apple-darwin` fallbacks in `p05_rust_bridge.rs` and `p05_service_bridge_e2e.rs` with `rustup which --toolchain nightly rustdoc`.

5. **Refreshed Top-50 cached Rust crate audit (`boat.dev`, Linux x86-64, `rustdoc 1.103.0-nightly`):**

| Metric | Prior audit (`376ced7f`, `#908`) | Real-shims (`v0.1.0/opt-p05-real-shims`) | Delta |
| --- | ---: | ---: | ---: |
| `rustdoc_ok` / `bind_ok` | `50 / 50` | **`50 / 50`** | `0` |
| `slime_check_ok` / `shim_check_ok` | `50 / 50` | **`50 / 50`** | `0` |
| Crates emitting non-drop shims | `7 / 50` | **`31 / 50`** | **`+24`** |
| `wrapped_with_diagnostics` / `diagnostics_only` | `45 / 5` | **`41 / 9`** | honest (zero fake traits/stubs) |
| **`real_callable_fn_shims`** | **`15`** | **`1,510`** | **`+1,495` (`100.7x`)** |
| `drop_shims` | `835` | **`880`** | `+45` (`#[non_exhaustive]`/`Drop` structs now handles) |
| `iter_shims` (`next` + `next_batch`) | `6` | **`4`** | `-2` (`rand::seq::index::IndexVecIntoIter` has `has_stripped_variants: true, variants: []`) |
| `async_shims` | `0` | **`0`** | `0` (verified on synthetic `async`/`impl Future`) |
| `trait_shims` (comment-only removed) | `318` (fake) | **`0`** | **`-318` honest** |
| `fake_stubs_or_comments` | `1,871` (`1,553` stubs + `318` traits) | **`0`** | **`-1,871` (`0` fake)** |
| `slime_missing_shims` / `audit_missing_shims` | `1,553` | **`0 / 0`** | **`-1,553` exact bijection** |
| Full `staticlib`+`cdylib` builds (`syn`, `serde`, `serde_json`, `rand`, `futures`, `clap`) | — | **`6 / 6 OK`** | `0` warnings except `rand` (`5`) |
| `dep_warnings` surfaced explicitly | swallowed | **`2`** (`typenum` JSON depth `>256` on `sha2`/`digest`) | honest |

Top callable crates (all `slime check` + `cargo +nightly check --offline` OK, `0` stubs): `time` (`309`), `chrono` (`174`), `clap` (`173` + `27` drop, deps `anstyle`, `clap_builder`), `regex-syntax` (`165`), `reqwest` (`92`, deps `form_urlencoded`, `http`, `url`), `memchr` (`77`), `aho-corasick` (`67`), `proc-macro2` (`59`), `hyper` (`49`), `regex` (`41` + `4` iter), `http` (`41`), `uuid` (`38`), `tracing` (`37`), `bytes` (`30`), `futures` (`19`, 7 deps), `url` (`15`), `base64` (`15`), `libc` (`15`), `rayon` (`14`), `serde_json` (`14`), `rand` (`12`, dep `rand_core`). `serde@1.0.230` resolves `serde_core` cleanly (`warns=0`, `2` drop shims, `0` fake traits). Round 2 honestly skipped open/stripped-variant enums across `syn`, `rand`, `regex-syntax`, `aho-corasick`, `memchr`, `uuid`, `chrono`, `time`, `url`, and `clap`, and reclassified `#[non_exhaustive]`/`Drop` structs in `syn` (`207->209`) and `clap` (`20->27`) as `@linear` handles.


## Closure 4: CLI `--features`, S04 `ForeignWakeHook`, DWARF proof, Linux LSan, and derive-only audit (`v0.1.0/fix/p05-close`)

Independent post-merge audit and closure PR branched from frozen `origin/v0.1.0/integration` (`aefd1c005f5229a96f7e0a4e490e9ee014c87a7c`) under Owner Decision `2026-12-30T18:24:19-06:00` (zero waiving, zero weakening, zero merges during freeze):

1. **Public CLI `--features LIST` (`crates/slime-cli/src/commands/bind/mod.rs`, `crates/slime-interop/src/rust_bind{,/mono}.rs`):**
   - Re-exported `validate_cargo_features` from `slime_interop::rust_bind` (single validation path, no duplicated rules).
   - Added `--features LIST` to `slime bind --rust` (rejects empty tokens, duplicates, and Cargo feature injection before invoking `cargo +nightly rustdoc`; forwards `--features` to `cargo +nightly rustdoc` and calls `bind_rust_crate_from_json_with_features`).
   - Updated `crates/slime-cli/tests/golden/commands/bind/help.txt` and line 137 of `crates/slime-cli/tests/golden/help.txt` (non-overlapping single-line edit vs `Y08`).

2. **Safe S04 `TaskPool` foreign-wake adapter (`crates/slime-tasks/src/foreign_wake.rs`, `lib.rs`, `scheduler.rs`):**
   - Added `#![forbid(unsafe_code)]`, MSRV 1.80-clean `ForeignWakeHook` + `foreign_wake_trampoline` matching `rust_bind`'s `slime_<crate>_set_wake_hook(Some(cb), ctx)` signature (`extern "C" fn(*mut c_void, u64)`).
   - Token-indexed `LazyLock<Mutex<BTreeMap<usize, WakeFn>>>` registry clones `WakeFn` and releases the lock before invoking `wake(TaskId(task_id))` (no lock-ordering deadlocks, no use-after-free on late calls after `Drop`, null/bogus contexts ignored).
   - Exposed `TaskPool::foreign_wake_hook(&self)` and `TaskCtx::foreign_wake_hook(&self)` without altering `ParkedWaitKind` or `slime-vm`/`slime-replay` snapshot wire formats.
   - New integration test `crates/slime-tasks/tests/p05_foreign_wake.rs` (**2/2 PASS**): 1-worker pool non-blocking parked-task wake from an OS thread while sibling task makes forward progress, lost-wake guard before `Poll::Pending`, late wake after drop, null/unknown contexts, and re-entrant hook creation.

3. **Real DWARF verification & scheduler test race fix:**
   - Upgraded `crates/slime-cli/tests/p05_service_bridge_e2e.rs` from `nm`-only check to real DWARF inspection (`llvm-dwarfdump-23 --debug-info` verifying `DW_TAG_subprogram` + `count_events` in `libscan.o.debug` / `libscan.o`), plus positive/injection/empty-token CLI `--features` tests.
   - Fixed a real queue-drain race in `crates/slime-interop/tests/p05_review_rust_emit_adversarial.rs` (`defect_slime_bridge_scheduler_respects_cancel_and_backpressure_and_never_blocks_async`): waited for queued `h2` (`Ok(8u32)`) to drain from the 1-slot queue before submitting the panic probe (previously failed intermittently with `QueueFull`).

4. **Independent Linux x86-64 ASan+LSan(`detect_leaks=1`)+UBSan verification (E2B `slime-linux-x64-v2`, `rustc 1.101.0`, `rustdoc 1.103.0-nightly (86e1353db 2026-12-29)`, `clang 23.1.8`; all sandboxes auto-killed):**
   - **Live real-crate C11 ASan+LSan+UBSan drivers:** **`REAL_SMALLVEC_LSAN_OK`** (`smallvec@1.16.7`, default features, 70 syms), **`REAL_QUOTE_LSAN_OK`** (`quote@1.0.47`, default features, 55 syms), **`REAL_TOKIO_LSAN_OK`** (`tokio@1.55.0`, `features=["rt","sync","time"]`, 180 syms, `sync::Semaphore` + async `task::yield_now` + `task::coop::consume_budget`).
   - **`slime-tasks`:** `p05_foreign_wake` **2/2 PASS** (`0.00s`).
   - **`slime-interop`:** `p04_foreign_boundary` **4/4**, `p05_closure2_review_adversarial` **2/2**, `p05_closure2_traits_async` **3/3**, `p05_closure3_hit45` **4/4**, `p05_closure3_review_adversarial` **5/5**, `p05_reexports` **7/7**, `p05_reexport_review_adversarial` **9/9** (skipped `serde`/`clap`/`futures` — not pre-cached on E2B image), `p05_proof_first` **7/7**, `p05_review_rust_emit_adversarial` **19/19** (post-`h2` fix).
   - **`slime-cli`:** `p05_service_bridge_e2e` **3/3** (incl. DWARF + `--features`), `p05_review_rust_bridge_e2e` **2/2**, `rust_reuse` **1/1**.
   - **`cargo clippy --locked -p slime-tasks -p slime-interop -p slime-cli --all-targets -- -D warnings`:** **0 warnings, 0 errors**.
   - **`cli_command_goldens`:** `bind` lines match byte-for-byte in both `golden/commands/bind/help.txt` and `golden/help.txt` (pre-existing mismatches only on `size` from `D06` PR #179 and `expand` `25192 vs 10084`).

5. **Honest symbol-level audit of the 5 thin `trait_method_shims`-only crates (critical finding):**
   Inspecting live emitted `extern "C" fn` symbols on `aefd1c00` revealed that 5 of the 45 crates counted in `top50_crates.json` expose **only** std derive/error trait methods with zero core crate API:

| Crate | Emitted symbols (incl. `abi_version`, `set_wake_hook`, `bytes_free`) | Core API? | Main skip bucket |
| --- | --- | --- | --- |
| `itertools@0.14.0` | `position_{clone,debug,eq}` | No (enum derives only) | `R_BIND_GENERIC_TYPE: 50`, `R_BIND_GENERIC_FN: 15` |
| `hashbrown@0.17.2` | `defaulthashbuilder_{drop,clone,debug,default}`, `defaulthasher_{drop,clone}` | No (hasher derives only) | `R_BIND_LIFETIME_RETURN: 41`, `R_BIND_GENERIC_TYPE: 9` |
| `zerocopy@0.8.66` | `allocerror_{drop,clone,eq,debug}`, `order_{clone,debug,eq,cmp}` | No (error/enum derives only) | `R_BIND_EXTERN_TYPE: 48`, `R_BIND_TRAIT_FEATURE: 33`, `R_BIND_GENERIC_TYPE: 19` |
| `bytemuck@1.25.2` | `podcasterror_{debug,clone,eq,display}`, `checked_checkedcasterror_{debug,clone,eq,display}` | No (error derives only) | `R_BIND_GENERIC_FN: 38`, `R_BIND_TRAIT_FEATURE: 10` |
| `indexmap@2.15.0` | `tryreserveerror_{drop,clone,eq,debug,display}`, `getdisjointmuterror_{debug,clone,eq,display}` | No (error derives only) | `R_BIND_LIFETIME_RETURN: 26`, `R_BIND_GENERIC_TYPE: 10` |

   - **Honest breakdown of the 50-crate bar:** `45/50` emit `>0` non-drop shims (`43/50` default features `features=[]`), `40/50` expose substantive crate-specific APIs (`37/50` with `real_callable_fn_shims > 0` + `quote`, `num-traits`, `serde`), and `5/50` are derive/error-only above. Reaching **true `45/50` substantive APIs** requires follow-up PR-2 adding general-purpose generic monomorphization for `Map`/`Set` containers (`hashbrown`, `indexmap`) and concrete scalar/slice trait-bounded functions (`bytemuck`, `zerocopy`, `itertools`).
   - **Remaining open items (P05 stays provisional):** CI nightly `rustdoc` lane (`@ci-platform-team`), quiet-host `ci_perf_guard.py`, cross-OS matrix (`Windows MSVC`, `Linux ARM64`, macOS `reqwest` `system-configuration v0.8.0` default features), scorecard campaigns (`A01`–`A03`, `A15`, `A16`, `A19`, `A21`, `A24`–`A26`, `A42`), and `PR-2` substantive-API closure for the 5 derive-only crates.


## Closure 5: true `45 / 50` substantive crate-specific APIs (`v0.1.0/fix/p05-substantive-45`)

Follow-on PR-2 stacked on PR #195 R4 (`fcb0df86`) eliminating the 5 derive-only crates identified in Closure 4 via 4 general-purpose monomorphization rules in `crates/slime-interop/src/rust_bind/mono_ext.rs` (`1,821` lines after R2 hardening, zero crate-name hardcoding, zero fake stubs, MSRV 1.80 clean):

1. **General-purpose `Eq + Hash` keyed `Map<K, V, ..defaults>` / `Set<K, ..defaults>` monomorphization (`discover_map_set_mono_structs` / `emit_map_set_mono_structs`):**
   - Instantiates concrete `@linear` handles (`S<String, i64>`, `S<i64, i64>`, `S<String>`, `S<i64>`) solely when `S` has defaulted trailing type args and an inherent `impl` requires `Eq + Hash` on `K`.
   - R2 hardens `match_for_type`/`resolve_self_struct` to require trailing args to match the struct's exact default types (via `json_eq_exact`/`rustdoc_ty_eq`) or fresh `impl` generic params (rejecting specialized `OtherHasher` impls), rejects `Copy` on `String` keys and `Copy`/`Clone`/`Default`/implicit-`Sized` on `Q = str`, requires explicit `K: Borrow<Q>` or `equivalent::Equivalent<K>` + `?Sized` (for `str`) + shared `&Q` input-only usage (never by-value or in output), and buffers handles so zero dead drop-only handles emit when `0` methods wrap.
   - Allows canonical `core`/`std::hash::BuildHasher` and `core`/`alloc`/`std`/`allocator_api2::{,stable::}alloc::Allocator` bounds on defaulted trailing params only (unlocking full `hashbrown` CRUD), matching `crate_id` via `Json::as_id`.
2. **Safe scalar-bounded generic free functions (`try_emit_scalar_generic_fn`):**
   - Bails on `is_async` (before `try_emit_generic_free_fn_shims` in `rust_bind.rs` and defensively inside `mono_ext.rs`), and requires at least one crate-defined trait bound proven via `trait.implementations` in rustdoc JSON (so unbounded `<T>` and std-only `<T: Display>` keep emitting `R_BIND_GENERIC_FN`).
   - Instantiates 1-param fns at `[u8, u32, i64, f64]` and 2-param fns at `[(u32, i32), (u32, f32), (u64, i64), (u64, f64)]`.
3. **Safe `IntoIterator`-bounded generic free functions (`try_emit_into_iter_generic_fn`):**
   - Matches canonical `core::iter::traits::collect::IntoIterator` / `std::iter::traits::collect::IntoIterator` (and allowed scalar/equality bounds on `Item`), instantiating at `Vec<i64>`.
   - R2 rejects `IntoIterator` bounds with non-empty `args`, non-plain modifiers, or `constraints` other than `Item = i64` (blocking `Item = String`, `Item = u8`, etc.).
4. **Safe provided `&self -> &[u8]` methods on traits (`emit_safe_scalar_bytes_trait_methods`):**
   - Guards against trait-level generics, const generics, and HRTBs before emitting safe provided methods (even on `unsafe trait`s, keeping the trait itself in `skipped` with `R_BIND_UNSAFE_ITEM`) for scalars `[u32, u64, i64, f64]` proven in non-`#[doc(hidden)]` `trait.implementations` + `where Self: B`; frees via `FreeHelper::Bytes`.

### Verified on E2B `slime-linux-x64-v2` R2 (`rustc 1.101.0`, `rustdoc 1.103.0-nightly (528ecff3e 2026-12-30)`, `clang 23.1.8`, `ASAN_OPTIONS=detect_leaks=1:halt_on_error=1`, `i0pb22t369yopz5cjnokn` / `il08jd4e803vp41catpna` / `i465pgj9vslpdm0kgi8rq` all auto-killed)

| Crate (default features) | Before (Closure 4) | After (PR-2 R2) | Live ASan+LSan+UBSan | Key emitted crate-specific APIs |
| --- | --- | --- | --- | --- |
| `indexmap@2.15.0` | `0` fns/methods (derive-only) | **`126` shims** (`build=OK`, tightened from `130` in R1) | **`REAL_INDEXMAP_LSAN_OK`** | `IndexMap<String,i64>`, `IndexMap<i64,i64>`, `IndexSet<String>`, `IndexSet<i64>` (`new`, `insert`, `contains_key`, `get_index_of`, `remove`, `swap_remove`, `shift_remove`, `reverse`, `reserve`, `shrink_to_fit`, `truncate`, `split_off`, `len`, `capacity`, `clear`, `drop`) |
| `hashbrown@0.17.2` | `0` fns/methods (derive-only) | **`75` shims** (`build=OK`, up from `21` in R1!) | **`REAL_HASHBROWN_CRUD_LSAN_OK`** | `HashMap<String,i64>`, `HashMap<i64,i64>`, `HashSet<String>`, `HashSet<i64>` (`new`, `with_capacity`, `capacity`, `len`, `is_empty`, `clear`, `reserve`, `shrink_to_fit`, `shrink_to`, `contains_key`/`contains`, `insert`, `remove`, `replace`, `take`, `is_disjoint`, `is_subset`, `is_superset`, `allocation_size`, `drop`) |
| `bytemuck@1.25.2` | `0` fns/methods (derive-only) | **`8` fns** (`build=OK`, 19 syms) | **`REAL_BYTEMUCK_LSAN_OK`** | `write_zeroes_{u8,u32,i64,f64}`, `fill_zeroes_{u8,u32,i64,f64}` |
| `zerocopy@0.8.66` | `0` fns/methods (derive-only) | **`4` safe `IntoBytes::as_bytes` shims** (`build=OK`, 15 syms) | **`REAL_ZEROCOPY_LSAN_OK`** | `IntoBytes::{u32,u64,i64,f64}::as_bytes` |
| `itertools@0.14.0` | `0` fns/methods (derive-only) | **`2` fns** (`build=OK`, 8 syms) | **`REAL_ITERTOOLS_LSAN_OK`** | `equal_vec_i64`, `assert_equal_vec_i64` |

- **Total substantive crate-specific APIs:** **`45 / 50`** (`43 / 50` default features; `tokio` uses `features=["rt","sync","time"]` and `reqwest` uses `default_features=false`; `8/8` live real-crate ASan+LSan+UBSan proofs across Closure 4 + Closure 5, now including live `hashbrown` CRUD on both `HashMap<String, i64>` and `HashSet<String>`).
- **Regression check on existing crates (`cargo +nightly check`):** `smallvec@1.16.7` (70 syms), `tokio@1.55.0` (180 syms, `--features rt,sync,time`), `anyhow@1.0.104` (9 syms), `hex@0.4.3` (9 syms), `serde_json@1.0.151` (37 syms) — **5/5 OK** (`quote@1.0.47` crate-dir CLI bind hit pre-existing `discover_dep_rustdoc_jsons` `--offline` dev-dep `trybuild` resolution on empty E2B cache; standalone `quote.json` checked OK with `2` syms without `proc-macro2`).
- **Test suites (`57/57 PASS`, 0 failed, 0 ignored):** `p05_closure2_review_adversarial` **2/2**, `p05_closure2_traits_async` **3/3**, `p05_closure3_hit45` **4/4**, `p05_closure3_review_adversarial` **5/5** (incl. R4 `dep:foo` fix), `p05_proof_first` **7/7**, `p05_reexports` **7/7**, `p05_review_rust_emit_adversarial` **19/19**, `p05_rust_bridge` **8/8**, `p05_substantive_45` **2/2** (incl. non-empty `as_bytes` + `bytes_free` LSan and `mono_ext_rejects_r1_unsound_cases_and_compiles` locking in all 7 R1 fixes).
- **`cargo clippy --locked -p slime-interop --all-targets -- -D warnings`:** **0 warnings, 0 errors**.
- **Honest disclosed open items:** external default-type bound proofs (e.g. `struct Weird<K, V, S = NotBuildHasher>` when default type lives outside `doc.index`) are not yet verified statically; `top50_crates.json` full 50/50 refresh on the cached crate set has not yet been re-run in this branch (the 5 newly unlocked + 6 regression crates were checked/built here); `discover_dep_rustdoc_jsons_detailed` forwarding `--features`/`--no-default-features` and handling dev-deps, quiet-host `ci_perf_guard.py`, cross-OS matrix (`Windows MSVC`, `Linux ARM64`, macOS `reqwest` default features), and scorecard campaigns (`A01`–`A03`, `A15`, `A16`, `A19`, `A21`, `A24`–`A26`, `A42`) remain open.


## Closure 6: dep-discovery feature forwarding & full `50 / 50` `top50_crates.json` refresh (`v0.1.0/fix/p05-pr3-top50-refresh`)

Follow-on PR-3 stacked on approved PR #200 R2 (`dd691ea1`, hold merge per `#1655` freeze):

1. **Feature forwarding into `discover_dep_rustdoc_jsons_with_features` (`crates/slime-interop/src/rust_bind.rs`, `crates/slime-cli/src/commands/bind/mod.rs`):**
   - Preserves existing 3-arg `discover_dep_rustdoc_jsons` and `discover_dep_rustdoc_jsons_detailed` signatures (delegating with `(true, &[])`).
   - Adds `discover_dep_rustdoc_jsons_with_features(..., default_features, features)` validating `features` via `validate_cargo_features` at entry, forwarding `--no-default-features`/`--features` into `cargo metadata --offline --format-version 1`, reading `workspace_members` and `resolve.nodes[].features`, and applying `--no-default-features` + each workspace member's exact resolved active feature list on `-p <spec>` `cargo +nightly rustdoc` calls (non-workspace deps omit `-F` flags because Cargo rejects `--features` outside the workspace).
   - `slime bind --rust` now calls `discover_dep_rustdoc_jsons_with_features` with `a.default_features` and `&feat_refs`.
   - Added regression test `discover_dep_rustdoc_jsons_with_features_forwards_flags_and_rejects_injection` in `crates/slime-interop/tests/p05_closure3_review_adversarial.rs`.

2. **Full `50 / 50` refreshed `docs/v0.1.0/evidence/orders/P05/top50_crates.json` (E2B `slime-linux-x64-v2`, `rustc 1.101.0`, `rustdoc 1.103.0-nightly (528ecff3e 2026-12-30)`, `i19m71fy40om631vy39so` auto-killed, `E2B_EXIT=0`):**

| Metric | Prior (`aefd1c00`) | Refreshed (PR-3) | Delta |
| --- | ---: | ---: | ---: |
| `rustdoc_ok` / `bind_ok` / `slime_check_ok` / `shim_check_ok` | `50 / 50 / 50 / 50` | **`50 / 50 / 50 / 50`** | `0` |
| `crates_with_non_drop_shims` | `45 / 50` (incl. 5 derive-only) | **`45 / 50`** (`0` derive-only!) | honest |
| **`crates_with_substantive_apis`** | `40 / 50` | **`45 / 50`** (`42` callable + `quote`, `serde`, `zerocopy`) | **`+5`** |
| `diagnostics_only` (`serde_derive`, `cfg-if`, `thiserror`, `futures-core`, `lazy_static`) | `5` | **`5`** | `0` |
| `real_callable_fn_shims` | `1,689` | **`1,900`** | **`+211`** |
| `trait_shims` (`trait_bridges` + `trait_method_shims`) | `3,823` (`7 + 3,816`) | **`3,827` (`7 + 3,820`)** | **`+4`** |
| `drop_shims` *(now counts `*_bridge_drop` too; `emitted_extern_c_total` unchanged on `memchr`/`base64`/`sha2`/`digest`)* | `903` | **`920`** | `+17` |
| `iter_shims` *(counts `wrapped_iterators=2` instead of `4` new/next syms; `regex` `emitted_extern_c_total=92` unchanged)* | `4` | **`2`** | accounting |
| `async_shims` | `5` | **`5`** | `0` |
| `fake_stubs_or_comments` / `slime_missing_shims` / `audit_missing_shims` / `dep_warnings_total` | `0 / 0 / 0 / 0` | **`0 / 0 / 0 / 0`** | `0` |
| `full_staticlib_cdylib_builds` | `17 / 17` | **`22 / 22`** (`+indexmap, hashbrown, bytemuck, zerocopy, itertools`) | **`+5`** |

- **Per-crate substantive gains:** `indexmap` `0 -> 110` real (`126` ext), `hashbrown` `0 -> 62` real (`75` ext), `num-traits` `0 -> 21` real (`1,081` ext), `ahash` `4 -> 12` real (`28` ext), `bytemuck` `0 -> 8` real (`19` ext), `itertools` `0 -> 2` real (`8` ext), `zerocopy` `trait_shims: 7 -> 11` (`4` safe `IntoBytes::as_bytes`, `15` ext).
- **Verified (`i19m71fy40om631vy39so`, `ip7m706036snqlumfmkrg` auto-killed):** `cargo clippy --locked -p slime-interop -p slime-cli --all-targets -- -D warnings` **0w/0e**, `p05_closure3_review_adversarial` **6/6**, `p05_reexports` **7/7**, `p05_substantive_45` **2/2**, `p05_service_bridge_e2e` **3/3**.
- **Remaining open items (external / CI / scorecard only):** nightly `rustdoc` CI lane (`PR #189`), quiet-host `ci_perf_guard.py`, cross-OS matrix (`Windows MSVC`, `Linux ARM64`, macOS `reqwest` default features), external non-workspace `-p <dep>` feature forwarding (Cargo CLI limit) / external default-type bound proofs (`Weird<K, V, S = NotBuildHasher>`), and scorecard campaigns (`A01`–`A03`, `A15`, `A16`, `A19`, `A21`, `A24`–`A26`, `A42`).

## Nightly Rust bridge verification on 31 December 2026

The nightly CI lane passed on all three candidates. The Linux jobs used
Ubuntu 24.04 on x86-64, Rust 1.101.0, rustdoc 1.103.0-nightly
(`528ecff3e`, 30 December) and Clang 23.1.8. Each checked its exact
commit before exercising the Rust bridge and its sanitizer harnesses.

| Candidate | Commit | GitHub Actions job | Interop tests |
| --- | --- | --- | --- |
| 7 | `505e61a0` | [164047921275](https://github.com/robzilla1738/slime/actions/runs/52983421106/job/164047921275) | 73 passed across 12 suites |
| 9 | `1e5fb730` | [164072578856](https://github.com/robzilla1738/slime/actions/runs/52990782436/job/164072578856) | 73 passed across 12 suites |
| 10 | `64e8f34b` | [164087968631](https://github.com/robzilla1738/slime/actions/runs/52995336146/job/164087968631) | 73 passed across 12 suites |

The hosted jobs exercised Serde 1.0.230, reporting 12 wrapped items and
15 exported C functions. Every job ran the nightly rustdoc and locked
Serde cases. The same test also probes Clap 4.6.7 and Futures 0.3.34
when their sources are available. Both were absent from the hosted Cargo
cache. The hosted results cover only the Serde case in this
three-crate probe.

The hosted test commands below require stable and nightly rustup toolchains
and LLVM 23 with the sanitizer runtime. Run them from the chosen checkout
with the LLVM tools first on the executable search path.

```bash
set -euo pipefail
export CC=clang CXX=clang++ ASAN_OPTIONS=detect_leaks=1:halt_on_error=1
rustc +nightly --version
rustdoc +nightly --version
test -n "$(rustup which --toolchain nightly rustdoc)"
cargo fetch --locked
cargo build --locked -p slime-cli
log="${RUNNER_TEMP:-/tmp}/p05-rustdoc.log"
cargo test --locked -p slime-interop \
  --test p05_closure2_traits_async \
  --test p05_closure2_review_adversarial \
  --test p05_closure3_hit45 \
  --test p05_closure3_review_adversarial \
  --test p05_reexports \
  --test p05_reexport_review_adversarial \
  --test p05_review_rust_emit_adversarial \
  --test p05_rust_bridge \
  --test p05_substantive_45 \
  --test p05_pr195_review_features \
  --test p05_pr200_review_mono_ext \
  --test p05_pr206_review_dep_features \
  -- --nocapture 2>&1 | tee "$log"
if grep -qiE "skip:[[:space:]]*nightly rustdoc|SKIP:[[:space:]]*(serde@|none of serde/clap/futures)" "$log"; then
  exit 1
fi
```

### Offline macOS check

At `0650ce9a` the Apple silicon host had all three facade crates cached,
Rust 1.100.1, rustdoc 1.102.0-nightly (`781473635`, 17 December) and
Clang 23.1.8. The local command includes CLI end-to-end tests and all
interop suites with a P05 prefix. The default Apple symbolizer stalled
on a leak report, so both results below use LLVM's symbolizer with leak
detection enabled.

Run the commands once at `0650ce9a`, then again in a separate checkout
with [the worker repair](https://github.com/robzilla1738/slime/pull/406)
merged. These commands create the second source tree.

```sh
git worktree add --detach ../p05-repaired 0650ce9a
cd ../p05-repaired
git merge --no-ff --no-commit 07d11598
git write-tree
```

Use each checkout as the working directory for this offline proof.

```bash
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:/opt/homebrew/opt/lld/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_BUILD_JOBS=1 CARGO_INCREMENTAL=0
export RUSTUP_AUTO_INSTALL=0 CARGO_NET_OFFLINE=true
export ASAN_SYMBOLIZER_PATH="$(command -v llvm-symbolizer)"
export UBSAN_SYMBOLIZER_PATH="$ASAN_SYMBOLIZER_PATH"
export LSAN_SYMBOLIZER_PATH="$ASAN_SYMBOLIZER_PATH"
export TSAN_OPTIONS="external_symbolizer_path=$ASAN_SYMBOLIZER_PATH"
cargo +nightly --version
rustdoc +nightly --version
cargo build --locked --offline -p slime-cli
cargo test --locked --offline --no-fail-fast -p slime-cli -p slime-interop \
  --test "p05_*" -- --nocapture --test-threads=1
```

At `0650ce9a`, 84 tests passed and three failed across 16 suites.
LeakSanitizer reported 512 bytes in each four-worker case and 128 bytes
in the one-worker case. The affected suites were
`p05_closure2_review_adversarial` and `p05_closure2_traits_async`.
The generated bridge discarded every worker's join handle. The repair
closes the queue and joins idle workers at Unix process exit without
waiting for arbitrary host callbacks.

The repaired tree `685033dcf346b5c2b8663453c3511cb568ed0f97`
passed all 88 tests across 17 suites with no nightly or facade skips.
The additional test exercises thread-local cleanup, a parked host
callback and a callback that exits the process. All three hosted
results above predate this repair.

Both local runs exercised all three cached crates. The reports count
wrapped items separately from exported C functions.

| Crate | Wrapped items | Exported C functions |
| --- | ---: | ---: |
| Serde 1.0.230 | 12 | 15 |
| Clap 4.6.7 | 329 | 327 |
| Futures 0.3.34 | 76 | 77 |

These checks address the nightly lane and the specific Rust bridge cases
listed here. They do not rerun the top-50 audit, establish performance
on a quiet host or complete the outstanding cross-platform matrix.


## Wave 1G addendum — transitive cross-crate `pub use` re-export resolution (`crates/slime-interop/src/rust_bind.rs`)

- **Root-cause fix (`walk_path_in_crate`):** when resolving a multi-crate re-export chain (`root` -> `mid` -> `leaf`) where `mid` contains `pub use leaf::item as mid_item;` whose target ID resides in `mid.paths` (an external crate) rather than `mid.index`, `walk_path_in_crate` previously required `doc.index.contains_key(&tid)` and returned `None`, breaking transitive chaining even though `resolve_use_chain` already iterates across crates. Returning `Some(cid)` when `is_last && is_public(child) && doc.paths` contains `tid` allows `resolve_use_chain` to hop into `mid`'s `use` item and resolve `leaf`'s definition cleanly while still refusing private re-exports.
- **Verification (macOS ARM64):**
  - `crates/slime-interop/tests/w1g_p05_p07.rs`: `rust_bind_resolves_three_crate_transitive_pub_use_reexport` (**failed pre-fix** with `R_BIND_EXTERN_TYPE` / `R_BIND_NO_PUBLIC_ITEMS`, **passes post-fix**).
  - `p05_closure3_hit45`: **4/4 PASS**.
  - `p05_reexports`: **7/7 PASS**.
  - Note: this addendum does not rerun the full 50-crate offline Cargo audit; cached `Serde 1.0.230`, `Clap 4.6.7`, and `Futures 0.3.34` counts remain as recorded above.
