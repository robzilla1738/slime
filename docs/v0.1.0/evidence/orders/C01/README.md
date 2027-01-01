# C01 Evidence — Shrink and fence the code that must be trusted

## Summary

- **Order:** `C01` (author: `c01-builder`, Round 3 addressing `#573`)
- **Base commit (initial):** `4e25d22dfea2667fbbc910dd8b1945ac6773f8aa` (`origin/v0.1.0/integration`)
- **Merged integration commits:** `d2ec94b2e32a830accfeba640428e6b1b4875ccc` (`G02`), `d6a732feec3b6350dcb020aaf700aa536b2e006e` (`L10`), `01b73af4d08c24ca608cc21090a5cee312e30c0b` (`L08`), `28771c36db560dce51cdde0d7a012112d37d04ef` (`D10`), `f2bd76e62da44937e9343fd0334c57ce01971d71` (`S03`), `bb4571bf4be0959c679b98d840d0baf14eb8f17e` (`P04`), and `e7788147e6a20122f52da19048ce7ea4f0e4821c` (`opt-stdlib-dedup`)
- **Work branch:** `v0.1.0/work/C01-shrink-and-fence-the-code-that-must-be-t` (PR #99)
- **Proof-first commit:** `f853d6f77f58b2ffd11ac5e26333ad6b104af36c`
- **Round 1 submitted commit:** `9b55b4869ea94eaa28954fd7beb60e9af79951ec` (returned in `#535`)
- **Round 2 submitted commit:** `2e857b07585d5857cd4f11d4134f248ca5932a0b` (returned in `#573` for 2 items: `evil.cpp`+`evil.hpp` size vs `40,638` ratchet, and merging `e7788147` incl. `P04`)
- **Round 3 commit:** `HEAD` (fix commit `43718ef3` + merge of `e7788147` + `60,000`-line `evil.cpp`+`evil.hpp` fixture + post-`P04` ratchet `42,009`)
- **Machines:**
  - macOS ARM64 (Apple M5 Max): `rustc 1.100.1 (20ddd0171 2026-11-25)`, `Homebrew clang version 23.1.8`, Python 3
  - Linux x86-64 (`boat.dev` sandbox `bx_j92w47wu`, auto-deleted, `$0.0018`): `Ubuntu clang version 23.1.8`

## Round 2 Fixes for Review Return `#535`

1. **Generated boundary wrapper parity (`runtime/contracts/gen_trusted_wrappers.py`, `runtime/slime-rt-c/slime_trusted_wrappers.{h,slime}`):**
   - Added `tbl` to `OPTIONAL_PTR_PARAMS` for all 6 `slime_prim_dma_*` functions (`prepare`, `cpu_access`, `submit`, `complete`, `cancel`, `reclaim`).
   - Added zero-length-nullable buffer pointers to `OPTIONAL_PTR_PARAMS` (`slime_prim_dma_prepare:buf`, `slime_prim_prov_register:base`, `slime_prim_prov_check:ptr`, `slime_prim_init_begin:ptr`, `slime_prim_init_write:src`) so wrappers no longer emit an unconditional `if (!ptr)` before `if (len > 0u && !ptr)`.
   - Added `slime_prim_dma_prepare` and `slime_prim_init_begin` to `STRICT_NZ_ALIGN_FUNCS` (`align == 0`).
   - Added `cap > 0u && !backing` and `cap > (size_t)UINT32_MAX` checks for `slime_prim_prov_table_init` (instead of treating entry count `cap` as bytes).
   - Removed the 112 dead commented-out `// wrapper:` lines from `slime_trusted_wrappers.slime`. `slime_trusted_wrappers.h` is the active generated C boundary wrapper layer (currently standalone/exercised by tests and not yet wired into LLVM codegen); `slime_trusted_wrappers.slime` holds pure Slime validation predicates plus 4 minimal `extern "c"` declarations.
   - Regression tests in `crates/slime-cli/tests/c01_trusted_fence.rs` assert exact wrapper-vs-direct-C parity for all 9 previously diverging cases (`tbl == NULL` x6, `(NULL, 0)` x5, `align == 0` x2, plus `prov_table_init`).

2. **`audit_mir_module` / `slime audit --trusted` (`crates/slime-mir/src/trusted/audit.rs`, `crates/slime-cli/src/v05_cli.rs`):**
   - Replaced manual traversal in `reachable_functions` with `Function::visit_func_ids` (covering `call_cleanup`, `Terminator::Call.args`, `Rvalue::Aggregate.operands`, `extra_args`, `CapabilityCall.args`, and intrinsics) plus `module.vtables` for `MirIntrinsic::FatPtrMake`.
   - Added all 7 previously omitted `slime_cap_*` exports (`slime_cap_desktop_free_buf`, `slime_cap_http_free_buf`, `slime_cap_net_internal_stream_fd`, `slime_cap_net_wait`, `slime_cap_process_free_buf`, `slime_cap_process_init`, `slime_cap_ws_free_buf`).
   - Filtered `crate::release::is_test_or_dev_fn` out of `module.entry_points` (falling back to non-test functions if all entry points are tests), eliminating `__test_0_generated_wrapper_checks -> Assert` noise on `slime_trusted_wrappers.slime`.
   - Stopped swallowing compile errors on `ast_fallback`: prints `warning: slime audit --trusted fell back to AST scan: ...` to stderr, exposes `"analysis_warning"` in JSON/human output, and expands AST `uses { ... }` / manifest capability names via `capability_symbol_prefix` so broken `uses { Fs }` files never report `dependency_count: 0`.
   - Added `"line_counts_source"` (`"measured"` via live `count_runtime_c_lines` inside a repo checkout, `"ratchet_ceiling"` otherwise) instead of presenting hardcoded ratchet constants as measured counts.

3. **Concurrent DMA races and pin leaks (`runtime/slime-rt-c/slime_primitives.c`):**
   - Added internal transitional state `#define SLIME_DMA_TRANSITION 6u`, `dma_state_is_busy`, `dma_restore`, and shared `dma_transition_from_submitted`.
   - All 6 DMA functions treat `SLIME_DMA_TRANSITION` as `SLIME_PRIM_ERR_DMA_BUSY` before reading non-atomic fields; `prepare`, `submit`, `complete`, `cancel`, and `reclaim` win the state CAS to `SLIME_DMA_TRANSITION` before validating `desc->seq`/pin metadata or mutating `bytes_transferred` / `prov_pinned` / `submitted_pin_addr` / `has_external_pin`, restoring the prior state on validation failure and release-storing the target state on success.
   - Note: on non-`SUBMITTED` states, `complete` / `cancel` return `SLIME_PRIM_ERR_DMA_BUSY` (if `TRANSITION`) or `SLIME_PRIM_ERR_DMA_STATE` without reading `desc->seq` outside the lock so concurrent `prepare` / `complete` / `cancel` stay TSan-clean.
   - Stress-tested with 1,000 concurrent `complete`-vs-`cancel` races and 1,000 concurrent double-`submit` races under ASan+UBSan and TSan on both macOS ARM64 and Linux x86-64 (zero clobbered `bytes_transferred`, zero leaked `pin_count`, `prov_revoke` succeeds).

4. **`check_contracts.py` hardening & `inventory.tsv` completion (`runtime/contracts/check_contracts.py`, `crates/slime-mir/src/trusted/{mod.rs,inventory.tsv,inventory.tsv.gz}`):**
   - Counted all 8 C/C++/header/ObjC extensions (`.c`, `.h`, `.m`, `.mm`, `.cpp`, `.cc`, `.cxx`, `.hpp`) in both `check_contracts.py` and `crates/slime-mir/src/trusted/mod.rs` (now capturing 148-line `runtime/slime-rt-native/slime_workers.hpp` and rejecting 60,000-line `evil.cpp`+`evil.hpp` test fixtures).
   - Enforced that all **20** `SLIME_PRIM_INLINE` helpers in `runtime/slime-rt-c/slime_primitives.h` appear in `inventory.tsv` with contracts and real test witnesses (`inventory.tsv`: **731 rows**, `inventory.tsv.gz`: **29,669 B**).
   - Hardened `_inventory_errors` to reject keyword witnesses (`return`, `unsafe`, `fn`, etc.), match witnesses as whole words (`\b<witness>\b`), and reject non-test production files as `proof_or_test` (allowing `runtime/contracts/check_contracts.py` and `runtime/slime-rt-tls/tls_interop_server.c` strictly for `host_capability` rows).
   - Replaced the 3 self-citing `rust_unsafe` rows with real test witnesses:
     - `rust_unsafe:slime-cranelift/fiber` -> `crates/slime-cranelift/src/net_park_tests.rs#blocked_reads_park_then_retry_with_nonblocking_probes`
     - `rust_unsafe:slime-wasm/ffi` -> `crates/slime-wasm/tests/node_smoke.mjs#slime_wasm_alloc`
     - `rust_unsafe:slime-interop/rust_emit` -> `crates/slime-interop/tests/coff_and_macho_ledger.rs#rust_and_swift_emitters_handle_keywords_and_result_error_boxes`

5. **`slime_safe_core.slime` alignment & honest accounting (`runtime/slime-rt-c/slime_safe_core.slime`):**
   - Aligned `dma_next_state` `event == 0` with `slime_prim_dma_prepare` (accepts states `0, 1, 3, 4, 5`; rejects `2` and internal transitional states) and added unit assertions for `1`, `3`, `4` -> `Some(1)` and `2` -> `None`.
   - Honest disclosure: `slime_safe_core.slime` is standalone (tested via `slime test`, not wired into C/LLVM codegen), and the **-277** net C line reduction in `runtime/slime-rt-c/` (`4,403 -> 4,126`) comes from macro deduplication (`SLIME_FMT_IF`, `SLIME_PRIM_DEF_ATOMICS`, `SLIME_PRIM_DEF_MMIO`) and helper consolidation (`dma_restore`, `dma_transition_from_submitted`).

## Deliverables Summary (`inventory.tsv`: 731 rows)

- `56` `core_tcb` exports (`runtime/slime-rt-c/slime_rt.h`) — all with direct test witnesses
- `76` `sys_primitive` entries (`56` exported `slime_prim_*` + `20` `SLIME_PRIM_INLINE` helpers in `runtime/slime-rt-c/slime_primitives.h`) — all with direct test witnesses
- `19` `obligation` invariants (`@slime-obligation` in `runtime/slime-rt-c/slime_primitives.h`) — all with direct test witnesses
- `5` `rust_unsafe` surfaces — all with real test witnesses
- `575` `host_capability` exports across the remaining runtime services (`375` with direct tests, `7` citing interop harness `runtime/slime-rt-tls/tls_interop_server.c`, and **`193` contract-only** citing `runtime/contracts/check_contracts.py#validate`; `0` core/primitive/obligation/rust_unsafe rows are contract-only)

## Trusted C Line Accounting (Honest Scope Disclosure)

| Scope (unique non-test `.c`/`.h`/`.m`/`.mm`/`.cpp`/`.cc`/`.cxx`/`.hpp`, excl. `parts/`, `tests/`, `contracts/`, `tools/`, `win32-compat/`, vendored `include/clap/`) | Lines | Limit / Ratchet | Status |
| --- | ---: | ---: | --- |
| `cdc18ee3` `runtime/slime-rt-c/` (all 8 exts; `.c` only: 833) | 960 | historical baseline | info |
| `cdc18ee3` all non-test `runtime/**/*.c` (excl. `interop_server`: 28,043) | 28,227 | historical baseline | info |
| `4e25d22d` `runtime/slime-rt-c/` (C01 start) | 4,403 | pre-C01 | info |
| Round 2 `runtime/slime-rt-c/` (hand-written) | **4,126** (-277 vs `4e25d22d`) | budget `< 8,000`, ratchet `<= 4,126` | PASS |
| Round 2 `runtime/slime-rt-c/` (incl. generated `slime_trusted_wrappers.h`) | **4,785** | budget `< 8,000` | PASS |
| Round 2 full `runtime/` (pre-`S03` merge, incl. 148-line `slime_workers.hpp`) | 38,820 | pre-`S03` ratchet | info |
| Round 2 full `runtime/` (post-`S03` PR #96 `f2bd76e6`) | 40,638 | pre-`P04` ratchet | info |
| Round 3 full `runtime/` (post-`P04` PR #98 `bb4571bf` + `e7788147`) | **42,009** | ratchet `<= 42,009` | **OPEN vs 8,000 brief target** |

Why full `runtime/` is `42,009` lines rather than `< 8,000`:
- `S03` PR #96 (`f2bd76e6`) added `+1,818` lines (`runtime/slime-rt-io`: `6,938 -> 7,614`; `runtime/slime-rt-tasks`: `7,242 -> 8,384`) for the real Windows IOCP driver; together with `runtime/slime-rt-tls` (`1,967`) and `runtime/slime-rt-store/slime_cap_db.c` (`393`), those 4 `S03`-era areas account for `18,358` lines.
- `P04` PR #98 (`bb4571bf`) added `runtime/slime-rt-abi/slime_abi_v1.{c,h}` (`1,371` non-test lines).
- Remaining non-`S03`/non-`P04` host capability C/C++ services (`slime-rt-store`, `slime-rt-desktop`, `slime-rt-record`, `slime-rt-native` incl. `slime_workers.hpp`, `slime-rt-clap`, `slime-rt-checkpoint`, `slime-rt-app`) total `18,154` lines and back existing applications and sanitizer suites.
- Core trusted C (`runtime/slime-rt-c/`: `4,126` hand-written / `4,785` with generated wrappers) is strictly `< 8,000`; whole-runtime C `< 8,000` remains explicitly open for owner decision / `--missed`.

## Proof First (Before vs After)

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-cli --test c01_proof_first -- --test-threads=1
```

- **Before (`f853d6f7` on `4e25d22d`)**: `test result: FAILED. 1 passed; 5 failed`
- **After (Round 2 `43718ef3`)**: `test result: ok. 6 passed; 0 failed` (10.20s)

## Verification Commands and Results

### Contracts, wrappers, amalgamations, Rust tests, Clippy, docs, and diff checks (macOS ARM64)

```sh
python3 runtime/contracts/gen_trusted_wrappers.py --check
python3 runtime/tools/amalgamate.py --check
python3 runtime/contracts/check_contracts.py --trusted-only
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-mir --test c01_trusted_inventory --test l13_verify_trust --test l13_review_verify_adversarial
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-cli --test c01_proof_first --test c01_trusted_fence --test cli_command_goldens --test cli_registry_contract --test l13_review_cli_adversarial --test l13_trusted_primitives --test t13_bind_audit
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
git diff --check
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

Results (macOS ARM64):
- `gen_trusted_wrappers.py --check`: `trusted wrappers fresh: slime_trusted_wrappers.h, slime_trusted_wrappers.slime`
- `amalgamate.py --check`: `runtime amalgamations fresh: 10 files`
- `check_contracts.py --trusted-only`: `trusted contracts OK: slime-rt-c (4126 / 8000 lines), inventory & witnesses verified, generated wrappers fresh`
- `slime-mir`: `c01_trusted_inventory` **5/5** (re-run post-merge after ratchet update: **5/5**), `l13_verify_trust` **6/6**, `l13_review_verify_adversarial` **5/5**
- `slime-cli`: `c01_proof_first` **6/6**, `c01_trusted_fence` **4/4** (re-run on Round 3 merged tree; covers ASan+UBSan, TSan, 9/9 wrapper parity, 10 `SLIME_PRIM_INLINE` assertions, 1,000+1,000 concurrent DMA race loops, 20,000-op deterministic fuzz, fork-based traps, `slime_safe_core.slime` + `slime_trusted_wrappers.slime`, `broken_fs.slime` fallback warning + `Fs`, `__test_*` exclusion, `line_counts_source: "measured"`, negative checks for missing row / missing file / keyword witness `"return"` / production file `slime_rt.c` / missing inline helper / 60,000-line `evil.cpp`+`evil.hpp`), `cli_registry_contract` **3/3**, `l13_review_cli_adversarial` **3/3**, `l13_trusted_primitives` **5/5**, `t13_bind_audit` **1/1** (note: pre-existing `cli_command_goldens` missing `expand` golden originates from `L08` on `origin/v0.1.0/integration`, not C01)
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: exit 0 (0 warnings, post-merge)
- `bash tools/check_docs_codeblocks.sh`: `OK: verified 95 slime code blocks (check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0)`
- `git diff --check`: clean
- `swarm.py verify --against origin/v0.1.0/integration`: clean

### macOS ARM64 & Linux x86-64 (`boat.dev`) C11 / C++17 / Freestanding / ASan+UBSan / TSan / `-O2` Bench

```sh
clang -std=c11 -ffreestanding -O2 -Wall -Wextra -Werror -DSLIME_FREESTANDING -Iruntime/slime-rt-c -c runtime/slime-rt-c/slime_rt.c -o rt.o
clang -std=c11 -ffreestanding -O2 -Wall -Wextra -Werror -DSLIME_FREESTANDING -Iruntime/slime-rt-c -c runtime/slime-rt-c/slime_primitives.c -o prim.o
nm -u rt.o
nm -u prim.o
clang++ -std=c++17 -fsyntax-only -Wall -Wextra -Werror -Iruntime/slime-rt-c -x c++ -
```

- **macOS ARM64 (`clang 23.1.8`)**: `RT_NM=` (empty), `PRIM_NM=` (empty), C++17 OK; ASan+UBSan (`test_slime_rt`, `test_l11_memory`, `test_l13_primitives`, `test_l13_systems`) PASS; TSan (`test_l13_primitives`, `test_l13_systems`) PASS; `-O2` `bench_l13_systems`: `allocator=1.087x`, `lockfree_spsc=0.989x`, `page_table=1.011x`, `serial_mmio=1.016x`.
- **Linux x86-64 (`boat.dev` `bx_j92w47wu`, auto-deleted, `$0.0018`, `Ubuntu clang 23.1.8`)**: `LINUX_RT_NM=` (empty), `LINUX_PRIM_NM=` (empty), C++17 OK; ASan+UBSan (`test_slime_rt`, `test_l11_memory`, `test_l13_primitives`, `test_l13_systems`) PASS; TSan (`test_l13_primitives`, `test_l13_systems`, plus standalone 1,000+1,000 DMA race harness `LINUX_DMA_RACE_TSAN_OK`) PASS; `-O2` `bench_l13_systems`: `allocator=1.545x`, `lockfree_spsc=1.008x`, `page_table=0.999x`, `serial_mmio=0.981x` (`ALL_LINUX_C_CHECKS_OK`).

### Performance / Size Guard (Round 1 paired equal-length baseline, Round 2 delta)

```sh
git worktree add --detach /tmp/slime-c01-eq-base d2ec94b2e32a830accfeba640428e6b1b4875ccc
git worktree add --detach /tmp/slime-c01-eq-cand d4d2704c5640c6b46e2626940747dcb119e6883d
cd /tmp/slime-c01-eq-base && CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo build --locked --release -p slime-cli && python3 tools/ci_perf_guard.py --slime target/release/slime --out /tmp/c01-base-perf.json
cd /tmp/slime-c01-eq-cand && CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo build --locked --release -p slime-cli && python3 tools/ci_perf_guard.py --slime target/release/slime --baseline /tmp/c01-base-perf.json --out /tmp/c01-cand-perf.json --max-growth-pct 2
```

- Round 1 paired equal-length result (`d2ec94b2` vs `d4d2704c`, no override): `ci_perf_guard: OK` (`compiler_bytes` `31,597,344 -> 31,722,688`, `+125,344 B` / **`+0.397%`**, all 4 sample binaries `+0 B`, `shop.cache_bytes` `-1 B`).
- Round 2 did not re-run `ci_perf_guard.py` (delta vs Round 1 is `+1,119 B` in `inventory.tsv.gz` `28,550 -> 29,669 B` plus ~100 lines of audit Rust in `slime-mir`/`slime-cli`, zero runtime-linked codegen change).

## Remaining Risks and Pre-Existing Disclosures

- **Whole-runtime `< 8,000` line target**: core `runtime/slime-rt-c/` is `4,126` hand-written lines (`4,785` incl. generated wrappers), strictly `< 8,000`; full `runtime/` post-`S03`/`P04` is `42,009` lines (`--missed` / owner decision disclosed above).
- **Standalone artifacts**: `slime_safe_core.slime` and `slime_trusted_wrappers.h` are not yet wired into LLVM codegen.
- **Contract-only & interop-harness `host_capability` rows**: `193` `host_capability` rows cite `runtime/contracts/check_contracts.py#validate` and `7` cite `runtime/slime-rt-tls/tls_interop_server.c`; `0` `core_tcb`, `sys_primitive`, `obligation`, or `rust_unsafe` rows are contract-only.
- **Pre-existing default-mode `check_contracts.py` issues (outside C01 claimed files)**: `contract_parser.py` mis-scans `__atomic_load_n`/`__volatile__` in `slime_primitives.c` and `main` in `bench_l13_systems.c`; post-`S03` contract header sync (`check_contracts.py --trusted-only` checks 100% of `slime-rt-c` exports, inline helpers, obligations, witnesses, wrappers, amalgamations, and line budgets). `P04` (`bb4571bf`) fixed `gen_slime_binding.py` (`629` functions fresh).
- **Not run in Round 2**: Windows execution of `slime_trusted_wrappers.h` / `slime_safe_core.slime`; full `runtime/contracts/run_sanitizers.py`; paired `ci_perf_guard.py` rerun post-`S03`; full `A01`/`A02`/`A26` scorecard campaigns.
- `c01_trusted_fence.rs` keeps its inline C harness in a temp directory rather than adding a `.c` file under `runtime/slime-rt-c/tests/` to avoid colliding with `run_sanitizers.py` `unlisted_tests()`.

## Phase G — TLS Subset (`v0.1.0/opt-c01-g-tls`, base `376ced7f`)

Relocated all test-only TLS record/loopback/ephemeral-cert helpers out of shipped runtime C into `runtime/tests/tls/` and deduplicated the production OpenSSL transport layer without weakening TLS 1.2/1.3, SNI, ALPN, IPv6 SAN, or certificate-verification behavior. Neither `runtime/contracts/check_contracts.py` nor `crates/slime-mir/src/trusted/mod.rs` was modified (ratchet remains `45,113` while D08 holds `trusted/mod.rs`).

### Line Count Delta (`check_contracts.py._count_service_c_lines`)

| File / Scope | Before (`376ced7f`) | After (Phase G) | Delta |
| --- | ---: | ---: | ---: |
| `runtime/slime-rt-tls/slime_tls.c` | 1,451 | 638 | **-813** |
| `runtime/slime-rt-tls/slime_tls.h` | 140 | 79 | **-61** |
| `runtime/slime-rt-tls/slime_cap_tls.c` | 328 | 328 | 0 |
| `runtime/slime-rt-tls/` total counted | **1,919** | **1,045** | **-874 (-45.5%)** |
| Full `runtime/` counted (ratchet `45,113`) | **45,113** | **44,239** | **-874** |
| Core `runtime/slime-rt-c/` (budget `< 8,000`) | 4,126 | 4,126 | 0 |

### Changes

- **Moved test-only helpers to `runtime/tests/tls/tls_loopback_helpers.{h,inc}`** (included solely by `runtime/slime-rt-tls/test_slime_tls.c`):
  - `slime_tls_native_backend`, `slime_tls_session_create`, `slime_tls_session_destroy`, `slime_tls_encode_record`, `slime_tls_decode_record`, `slime_tls_loopback_handshake`, `slime_tls_tcp_loopback_echo_test`, `slime_tls_openssl_loopback_https_test`, their test-only types/constants (`SLIME_TLS_REC_*`, `SLIME_TLS_MAX_RECORD_LEN`, `slime_tls_backend_t`, `slime_tls_config_t`, `slime_tls_record_t`, `slime_tls_session_t`), and static ephemeral-cert/loopback-server helpers.
  - Replaced `01_record_protocol_session.inc` (`693` L) with `01_platform_sigpipe.inc` (`55` L) retaining only the MSVC `slime_win32.h` guard, platform headers, and production `disable_sigpipe`.
- **Simplified `02_openssl_transport.inc`:**
  - Unified `slime_tls_conn_read`/`slime_tls_conn_write` retry/wait/timeout handling into `tls_conn_io` (using `tls_io_dir_t`, preserving `const`-safety and `SSL_R_UNEXPECTED_EOF_WHILE_READING`).
  - Unified handshake retry loops and connection allocation into `tls_handshake_step` (`tls_hs_mode_t`) and `tls_conn_new`, preserving `out_verify_code` and `min_version`/peer-cert checks verbatim.
  - Extracted `prepare_tls_fd`, `valid_min_version`, `to_ossl_min_proto`, removed redundant single-line braces, and compacted `!SLIME_USE_OPENSSL` stubs to one line each.
- **Synced metadata for the 8 removed test-only exports:**
  - `runtime/slime_runtime_contracts.h` (`40 -> 32` `slime-rt-tls` entries), regenerated `runtime/slime-rt-bindings/src/lib.slime` via `gen_slime_binding.py --write`, updated `crates/slime-mir/src/trusted/inventory.tsv{,.gz}` (`722 -> 714` data rows), and updated `crates/slime-mir/tests/c01_trusted_inventory.rs` (`722 -> 714`, `host_capability` `566 -> 558`).
  - Note: `runtime/contracts/run_sanitizers.py` was not modified (no collision with D08).

### Verification (Linux x86-64 `boat.dev`, `Ubuntu clang 23.1.8`, `OpenSSL 3.0.13`, `rustc 1.101.0`)

- **Contracts / amalgamations / compatibility:**
  - `amalgamate.py --check`: `runtime amalgamations fresh: 10 files`
  - `check_contracts.py --trusted-only`: `trusted contracts OK: slime-rt-c (4126 / 8000 lines), inventory & witnesses verified, generated wrappers fresh`
  - `slime-rt-tls` contract/header audit: `contract minus exported: []`, `_clang_errors: []`, `exported minus contract: ['slime_tls_set_wait_hook']` (pre-existing from S03)
  - `clang -std=c11 -fsyntax-only -Wall -Wextra -Werror -pedantic runtime/slime-rt-tls/slime_tls.h` (with and without `-DSLIME_USE_OPENSSL`): PASS
  - `node --test tools/tests/r19_review_mingw_compat.test.mjs`: **2/2 PASS**
- **Shipped object symbol check (`-std=c11 -O2 -Wall -Wextra -Werror -pedantic`):** `slime_tls.c` (with and without `-DSLIME_USE_OPENSSL`) and `slime_cap_tls.c` compile cleanly with **0** test-only helper symbols in `nm` output.
- **Sanitizers (ASan+LSan, TSan, UBSan):**
  - `run_sanitizers.py` `slime-rt-tls` manifest entries (`s03_tls_coop`, `test_slime_tls`, `tls_interop` -> `verify_tls_interop.py` across `openssl s_client`, `curl`, Python `ssl`, `slime_tls_connect_fd`): **9/9 PASS**
  - Extra OpenSSL C suites (`test_slime_tls` w/ `-DSLIME_USE_OPENSSL`, `s03_review_tls_adversarial`, `s05_review_tls_adversarial` default, `s05_tls_concurrency_proof`): **ALL PASS** under ASan+LSan+UBSan and TSan (`EMB_NUL_SNI_RC=-1`, `CLOSE_WHILE_READ: close_rc=0 close_ms=0 read_rc=0 read_ms=50`, `TLS12_DOWNGRADE_REJECT_RC=-3`).
  - *(Pre-existing disclosure: opt-in `S05_TEST_CONCURRENT_RW=1` in `s05_review_tls_adversarial.c` triggers a TSan race inside `libcrypto.so.3` between concurrent `SSL_read` and `SSL_write` on the same `SSL*` — unrelated to Phase G; `SSL*` requires external serialization for concurrent full-duplex threads.)*
- **Rust & Clippy:**
  - `cargo test --locked -p slime-net`: **7/7** test binaries PASS (`net_suite` 7/7, `review_no_std_adversarial` 4/4, `s05_proof_first` 6/6, `s05_review_adversarial` 7/7, `ticket21_http_fuzz` 1/1, `tls_suite` 5/5, `v007_transport` 3/3)
  - `cargo test --locked -p slime-mir --test c01_trusted_inventory --test c01_review_trusted_inventory_adversarial`: **5/5** + **4/4** PASS
  - `cargo test --locked -p slime-cli --test c01_trusted_fence --test s05_network_e2e --test s05_review_network_e2e`: **4/4** + **2/2** + **2/2** PASS
  - `cargo clippy --locked --workspace --all-targets -- -D warnings`: exit 0 (0 warnings)
- **Not run in Phase G:** `gen_slime_binding.py --check` on Linux (`sdl3.pc` absent on `slime-v010-base`; regenerated cleanly locally via `gen_slime_binding.py --write` and verified zero `slime-rt-tls` stale/binding diffs in `check_contracts.py`); Windows MSVC build; full `run_sanitizers.py` across unrelated services (pre-existing `unlisted_tests()` entries outside `slime-rt-tls`).

## Wave 2E Addendum — `slime_safe_core.slime` Verification Wiring (`slime-mir::trusted`)

- Added `SAFE_CORE_SLIME_PATH`, `SAFE_CORE_REQUIRED_FNS`, `SafeCoreContractReport`, `verify_safe_core_exports`, and `verify_safe_core_contract` to `crates/slime-mir/src/trusted/mod.rs` (zero C lines added to `runtime/`).
- Verified `runtime/slime-rt-c/slime_safe_core.slime` compiles cleanly through `slime-syntax -> slime-hir -> slime-check -> slime-lower -> slime-mir -> slime-vm`, exports all 17 required functions, reaches only baseline `core_tcb` trap/frame helpers (zero `host_capability`, `sys_primitive`, or unregistered externs) in `audit_mir_module`, matches `slime_rt.h` trap codes, and rejects missing exports, `@!trusted`, and drifted trap tables (`crates/slime-lower/tests/c01_safe_core_wiring.rs`).
