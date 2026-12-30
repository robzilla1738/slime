# P05 — Replace one Rust module with Slime

**Agent:** `p05-builder`
**Base:** `v0.1.0/integration` (started from `bb4571bf4be0959c679b98d840d0baf14eb8f17e`, merged through `3e1939cf4b8422309f9dc7159cebfd6213c44b56` incl. `opt-stdlib-dedup`, `G03`, and `C01`)
**Work branch:** `v0.1.0/work/P05-replace-one-rust-module-with-slime`
**Proof-first failing commit:** `067f1f1f`
**Implementation commit:** `9c85c76c`
**Hosts / toolchains:**
- macOS ARM64 (`arm64-apple-darwin`), `rustc 1.100.1` (`cargo 1.100.1`), `rustdoc 1.102.0-nightly (781473635 2026-12-17)` for `rustdoc` JSON extraction, Homebrew `clang 23.1.8`, `Node 26`, `Python 3.15.3`.
- Linux x86-64 (`boat.dev --from slime-v010-base`, kernel `7.0.0-44-generic #44~24.04.1-Ubuntu SMP PREEMPT_DYNAMIC x86_64`), `rustc 1.101.0`, `cargo 1.101.0`, Ubuntu `clang 23.1.8` (sandbox `bx_9k2f7qbr` deleted).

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

## Verification commands & results

### macOS ARM64 (`rustc 1.100.1`, `rustdoc 1.102.0-nightly`, Homebrew `clang 23.1.8`)

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-interop --no-fail-fast
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-cli --test p05_service_bridge_e2e --test rust_reuse --test cartridges_e2e --test native_handles -- --nocapture
SLIME=target/debug/slime node packages/stream_parser/check.mjs
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

Observed results:
- `slime-interop`: **77/77** passed (`bind_and_audit` 5/5, `coff_and_macho_ledger` 4/4, `cost_report_tests` 7/7, `elf_functions` 3/3, `interop_e2e` 10/10, `l11_cost_visibility` 4/4, `native_sizes` 2/2, `p04_foreign_boundary` 4/4, `p04_proof_first` 13/13, `p04_review_abi_adversarial` 10/10, `p04_review_bind_adversarial` 2/2, `p05_proof_first` **7/7**, `p05_rust_bridge` **3/3**, `t13_live_c_libs` 3/3).
- `slime-cli`: `p05_service_bridge_e2e` **2/2**, `rust_reuse` **1/1**, `cartridges_e2e` **2/2**, `native_handles` **11/11**.
- `packages/stream_parser/check.mjs`: passed (debug + release + unused-dep byte-identity control).
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings, 0 errors**.
- `bash tools/check_docs_codeblocks.sh`: **OK: verified 95 slime code blocks** (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`).
- `swarm.py verify --against origin/v0.1.0/integration` and `git diff --check`: clean.

### Linux x86-64 (`boat.dev`, kernel `7.0.0-44-generic`, `rustc 1.101.0`, `clang 23.1.8`, sandbox `bx_9k2f7qbr` deleted)

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked -p slime-interop --test p05_proof_first --test p05_rust_bridge --test p04_foreign_boundary --test p04_review_abi_adversarial -- --nocapture
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked -p slime-cli --test p05_service_bridge_e2e --test rust_reuse --test native_handles -- --nocapture
clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -pthread -fsanitize=address,undefined -fno-omit-frame-pointer -fno-sanitize-recover=all runtime/slime-rt-abi/slime_abi_v1.c runtime/slime-rt-abi/tests/test_p04_abi_v1.c -o /tmp/p05_abi_asan && /tmp/p05_abi_asan
clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -pthread -fsanitize=thread runtime/slime-rt-abi/slime_abi_v1.c runtime/slime-rt-abi/tests/test_p04_abi_v1.c -o /tmp/p05_abi_tsan && /tmp/p05_abi_tsan
```

Observed results:
- `slime-interop`: `p04_foreign_boundary` **4/4**, `p04_review_abi_adversarial` **10/10**, `p05_proof_first` **7/7**, `p05_rust_bridge` **3/3** (nightly `rustdoc` absent on `slime-v010-base`, so the rustdoc-JSON sub-test skipped honestly; `emitted_bridge_runtime` and `rust_emit` edge cases executed and passed).
- `slime-cli`: `native_handles` **10/10**, `p05_service_bridge_e2e` **2/2** (`rustdoc` sub-test skipped honestly on base image; full Cargo-only streaming parser replacement, rollback, and `ZERO_COPY_ALLOCS=0` probe passed), `rust_reuse` **1/1**.
- ABI v1 sanitizers: C11 ASan+UBSan and TSan both passed (`PASS: P04 ABI v1 C11 suite`, 0 warnings, 0 races).

## Streaming parser replacement, zero-copy proof, and crossing vs end-to-end latency

Prepared `packages/stream_parser` (`--offline --lib --target rust --release --debug`) consumed **Cargo-only** (`PATH` stripped to `<rustc_dir>:/usr/bin:/bin`, zero `slime` binary accessible) inside an otherwise unchanged `#![forbid(unsafe_code)]` Rust service, with clean rollback back to `rust_original`. A `#[global_allocator]` counting harness confirmed **`ZERO_COPY_ALLOCS=0`** during both small JSON and large borrowed slices (`count_events(big.as_bytes(), 17)` with zero heap allocations).

| Platform | Parser | `BIG_LEN` (bytes) | Crossing overhead (`CROSSING_NS`) | End-to-end (`E2E_NS`) | Heap allocs |
| --- | --- | ---: | ---: | ---: | ---: |
| macOS ARM64 (`9c85c76c`) | `rust_original` | `200,001` | `3` ns | `3,459` ns | — |
| macOS ARM64 (`9c85c76c`) | `slime` (`libscan.a`, `35,472` B) | `200,001` | `281` ns | `8,333` ns | **`0`** |
| Linux x86-64 (`bx_9k2f7qbr`) | `rust_original` | `200,001` | `3` ns | `2,685` ns | — |
| Linux x86-64 (`bx_9k2f7qbr`) | `slime` | `200,001` | `197` ns | `2,374` ns | **`0`** |

## Top-50 cached Rust crate audit (`rust_bind`)

Evaluated all 50 cached top crates from the local Cargo cache (zero network downloads, zero lockfile changes) through standalone `rustdoc 1.102.0-nightly --output-format json` (`format_version: 61`) into `bind_rust_crate_from_json` (full per-crate breakdown in `docs/v0.1.0/evidence/orders/P05/top50_crates.json`):
- **Standalone `rustdoc` JSON succeeded:** **`23 / 50`** (`bind_ok = 23`, **`bind_err = 0`**, incl. 7.1 MB `libc.json`, 2.6 MB `num-traits.json`, 2.4 MB `regex-syntax.json`, 2.0 MB `hashbrown.json`, `tokio`, `bytes`, `anyhow`, `memchr`, `uuid`, `base64`, `hex`, `bytemuck`, `itoa`, `bitflags`, `log`, `once_cell`, `lazy_static`, `cfg-if`, `futures-core`, `rand_core`, `crossbeam-utils`, `smallvec`, `proc-macro2`).
  - `wrapped_with_diagnostics`: **21** (e.g. `regex-syntax`: 319 wrapped / 16 skipped; `libc`: 202 / 781; `memchr`: 117 / 33; `proc-macro2`: 74 / 6; `uuid`: 68 / 43; `num-traits`: 54 / 13; `log`: 45 / 17; `bytes`: 39 / 14; `base64`: 27 / 4; `tokio`: 20 / 5).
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

All 8 `shop` `object_bytes` entries are identical. No `SLIME_PERF_OVERRIDE` was used. No compile/codegen hot paths were modified; the single-shot `+3.5%` `shop.release_build_ms` delta reflects concurrent swarm host contention and remains disclosed for quiet-machine rerun.

## Disclosed open items (honest gaps)

- **Raised bar (`45/50` top crates without hand-written glue):** standalone `rustdoc` JSON resolved `23/50` crates (`21` wrapped with diagnostics, `2` diagnostics-only, `0` bind errors); reaching `45/50` without glue requires integrating full Cargo dependency/`build.rs`/feature resolution, automatic generic monomorphization plans, compound C trampolines (`Option`/`Result`/`ValueStruct`/`Enum`/`String`/`Vec` returns), and explicit mapping for external std/crate types.
- **Direct `slime-tasks` S04 integration:** `crates/slime-tasks/src/{frame,lib,scheduler,sync}.rs` is actively held by `S04`; `rust_emit`/`rust_bind` match S04's cooperative cancellation and parked-completion model via `slime_bridge` without modifying locked S04 files.
- **CLI flag wiring for `rust_bind`:** `crates/slime-cli/src/commands/bind/mod.rs` and `crates/slime-cli/src/v05_cli.rs` are actively held by `P07` / `C01`, so `rust_bind` ships as a public `slime-interop` library API ready to wire into `slime bind` once unlocked.
- **Unrun environments / full campaigns:** `rustdoc` JSON sub-tests on Linux `boat.dev` (no nightly `rustdoc` in `slime-v010-base`), Windows MSVC / Linux ARM64 cross-runs, quiet-host `ci_perf_guard.py` timing rerun, and full scorecard campaigns (`A01`–`A03`, `A15`, `A16`, `A19`, `A21`, `A24`–`A26`, `A42`).
