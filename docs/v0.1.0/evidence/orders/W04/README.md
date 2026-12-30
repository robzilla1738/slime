# W04 · Snapshot a running program

- **Branch:** `v0.1.0/work/W04-snapshot-a-running-program`
- **Base commit (claim):** `1201c701296c784d73f0e0f99cfede5be64a6579` (`origin/v0.1.0/integration`)
- **Merged integration base:** `376ced7f20c32fe3f20fcd501b91de28851f72ae` (`origin/v0.1.0/integration`, including `C01-E`, `C01-A`, `P05` re-exports, `Z01`, PR #123 ratchet `45,113`, and PR #124)
- **macOS ARM64 host:** `Darwin 27.3.0 arm64` (Apple M5 Max), `Apple clang version 21.0.0 (clang-2100.5.3.3)`, `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`
- **Linux x86-64 sandboxes (all deleted after verification):** `Linux 7.0.0-44-generic x86_64` (AMD EPYC, `boat.dev --from slime-v010-base`), `Ubuntu clang version 23.1.8`, `rustc 1.101.0 (4fe83d837 2026-12-22)`, `cargo 1.101.0 (6b5fa4792 2026-12-16)`
- **Applicable scorecard rows:** `A01`, `A36`, `A37` (`tools/ci_perf_baseline.json` untouched; zero `SLIME_PERF_OVERRIDE`)

## Summary of Changes

1. **`runtime/slime-rt-checkpoint/` (`slime_checkpoint.c`: `393 -> 387` lines, `-6` lines; `slime_checkpoint.h` unchanged — same 9 exported C symbols)**
   - Replaced the flat `sc_page_t **` page table with a **2-level Copy-on-Write chunk table** (`SC_CHUNK_PAGES = 64`, 256 KiB/chunk) plus per-chunk `uint64_t dirty_masks` and portable `popcount64`, keeping `slime_ckpt_snapshot` proportional to dirty chunks/pages rather than total heap size.
   - Fixed step selection in `slime_ckpt_restore_for_step` to scan all retained snapshots for the maximum `snapshot_step <= target_step` (breaking ties by latest index), returning `false` without mutating the ring or `*out_step` when none qualifies, and making chunk retain rollback atomic on allocation failure.
   - Shared `zero_page`/`zero_chunk`, `rw_bytes`, and `cow_stage_and_commit` helpers with zero changes to the 9 exported ABI signatures in `slime_checkpoint.h`.
   - Expanded `test_slime_checkpoint.c` (`195` lines) with `mem_len = 0`, `SIZE_MAX`, `NULL`, non-monotonic step order, `target < min_step`, cross-chunk 64-page CoW isolation, `max_ckpts = 1` eviction, 100 MiB populated 1-dirty pause check (`< 1 ms`), retained 256 MiB CoW seek (`< 250 ms`), and write-barrier provenance tests.

2. **`crates/slime-vm/` live pause, capture, restore, and resume**
   - `crates/slime-vm/src/conc/scheduler.rs`: exposed `PendingStart`, `VmTask::{pending_start, lock_guards, pending_trap, polled_at_gen}`, and `VmScheduler::next_inline_scope` as `pub(crate)`; factored `drive_scheduler_body` and `step_task_until_event_bounded` with `SchedStepResult` / `TaskStepOut` (adds `#[allow(clippy::too_many_arguments)]` on `drive_scheduler_body`).
   - `crates/slime-vm/src/snapshot.rs`: added `VmExecSnapshot`, `VmCallStatus`, `Vm*Snapshot` structs, `rebase_compact_frame_snapshot` (delegating to `CompactFrameBuf::{decode, encode}`), `Vm::capture_exec_snapshot` (rejects `self.is_boundary_tainted()`), `Vm::restore_exec_snapshot`, `Vm::call_by_name_until_step`, and `Vm::resume_until_step`.
   - `crates/slime-vm/src/lib.rs`: re-exported snapshot structs/enums and `rebase_compact_frame_snapshot`.
   - `crates/slime-vm/tests/w04_vm_exec_snapshot.rs`: verifies step-by-step cut/capture/restore/resume on single-task `compute` and multi-task cooperative `ChanRecvWait` `coord_main` (asserting parked `CompactFrameBuf` capture and exact output `1969`), plus Round 2 restore rejections (truncated `frame.locals`, OOB `pending_start.func_id`, corrupt `saved_frames` with `base_depth = 99`).
   - `crates/slime-vm/src/conc/parked.rs`: added fallible bounds-checked `CompactFrameBuf::try_decode(&self) -> Result<Vec<Frame>, String>` (checking bounds, flags, tag validity, cold-table indices, slot bounds/duplicates, nesting depth `<= 32`, and trailing bytes); `decode` delegates to `try_decode`.

3. **`crates/slime-replay/src/snapshot/` (pure safe Rust, `#![forbid(unsafe_code)]`, zero new dependencies)**
   - `crates/slime-replay/src/identity.rs`: 1-word visibility change (`fn sha256` -> `pub(crate) fn sha256`) to reuse FIPS 180-4 SHA-256.
   - `crates/slime-replay/src/lib.rs`: `+1` line (`pub mod snapshot;`, shared register).
   - `mod.rs` (`229` lines): `SLMSNP01` magic, format version `1`, `SNAPSHOT_PAGE_SIZE = 4096`, `MAX_SNAPSHOT_BYTES = 256 MiB`, `MAX_SNAPSHOT_PAGES = 65_536`, `MAX_SNAPSHOT_ITEMS = 1_000_000`, `MAX_VALUE_DEPTH = 64`, `FLAG_PORTABLE` / `FLAG_DELTA` / `FLAG_SECRETS_SCRUBBED`, `TargetArch`, `SnapshotHeader`, `SnapshotError`.
   - `heap.rs` (`640` lines): `CowPageHeap` (2-level 64-page CoW chunks with `u64` dirty masks, `take_cow_checkpoint`, `snapshot_full`, `snapshot_delta`, `from_full_snapshot`), `DirtyPage`, `HeapObject`, `HeapReloc`, `RelocTarget`, `HeapSnapshot`, `GpuBufferFormat`, `GpuBufferSnapshot` (SHA-256 verified, incremental `delta_against`).
   - `state.rs` (`1,711` lines): `ProgramSnapshot`, `RuntimeCounters`, `PortableValue` / `PortableRefTarget` / `PortableTable` (full SoA generational handle & free-list invariant checks), S04 `PortableTask` / `PortableCompactFrame` / `PortableScheduler`, symbolic-only `ExternalEffectKind` / `ExternalEffectRequest` (no raw OS fd variant; NUL-free symbolic keys; `LogicalHandle` requires `generation >= 1` and `slot >= 1`), `CapabilityRebinder` + atomic `rebind_effects` (epoch check, `RejectOnRestore`, `ReplayFromReceipt` requires `Committed`, `RequireExactIdentity` enforces exact handle, alias rejection), `IdRemap` + `ProgramSnapshot::rebase` (injective/bijective checks, rewrites inline `CompactFrameBuf` via `vm_bridge::rebase_compact_frame`, updates `next_*` counters), dangling-reference validation across tasks/queues/`quantum_yielded`/`chan_net_waiters`/`scopes`/`chans`/`locks`/heap/tables/GPU/effects, `scrub_snapshot_secrets`, and `SnapshotCoordinator` (`Mutex` + `Condvar` RAII quiescent barrier).
   - `codec.rs` (`2,463` lines): canonical little-endian `encode_snapshot_bin`, `decode_snapshot_bin` (SHA-256 verified prior to parse, bounded allocation counts, `MAX_VALUE_DEPTH = 64`, strict bool/UTF-8/trailing-byte checks), `apply_delta_snapshot` (verifies `delta.heap.content_sha256` when `Some`, merges dirty heap and GPU pages, materializes GPU buffers), and `encode_snapshot_json`.
   - `vm_bridge.rs` (`1,197` lines): `snapshot_vm`, `restore_vm`, `snapshot_and_encode_vm`, `decode_and_restore_vm`, and `rebase_compact_frame`.
   - `crates/slime-replay/tests/w04_snapshot_suite.rs` (`963` lines, `#![allow(clippy::unwrap_used)]`): 7 end-to-end tests covering 10,000/10,000 random VM snapshots, bidirectional cross-chip handoff, 100 MiB populated delta pause (`< 1 ms`), delta merge + rebase + GPU + capability rebinding + secret scrubbing, concurrent `SnapshotCoordinator` consistency under 8 threads, adversarial corrupt/tampered/invalid rejections, and inline `CompactFrameBuf` pointer rebasing.

## Proof-First Baseline & Defects Fixed

### Failing Controls (Unmodified `1201c701`, `runtime/slime-rt-checkpoint/slime_checkpoint.c`, `393` lines)

Reproduced on macOS ARM64 (`-O2`) before editing `slime_checkpoint.c`:

```text
[before] restore(target=3) with only snap=10: ok=1 out_step=10 (BUG if ok=1!)
[before] restore(target=8) with snaps=[10,5,20]: ok=1 out_step=10 (expected ok=1 step=5)
[before] 100 MiB populated (25600 distinct pages), 1 dirty page pause: p50=0.093 ms p95=0.118 ms max=0.121 ms
```

1. **Contract violation (`snapshot_step <= target_step`):** `slime_ckpt_restore_for_step(target=3)` with only snapshot `10` returned `ok=1, out_step=10`.
2. **Sorted-order assumption:** `slime_ckpt_restore_for_step(target=8)` with snapshots `[10, 5, 20]` returned `ok=1, out_step=10` instead of `5`.

### Passing Controls & Post-Fix Defects Caught During Self-Audit

- **Inline `CompactFrameBuf` rebasing:** Rewriting logical heap/temp IDs initially left inline `RefTarget::{Heap, Temp}` IDs inside `CompactFrameBuf::bytes` stale; fixed via `rebase_compact_frame_snapshot` and covered by `rebase_rewrites_inline_compact_frame_refs_without_dangling_ids`.
- **Dangling reference coverage:** `ProgramSnapshot::validate()` expanded to check `quantum_yielded`, `chan_net_waiters`, `scopes`, `chans`, and `locks`.
- **Delta digest verification:** `apply_delta_snapshot` verifies `delta.heap.content_sha256` whenever `Some`.
- **Exact identity & NUL key validation:** `rebind_effects` enforces `fresh == req.logical_handle` for `RebindPolicy::RequireExactIdentity` and rejects NUL bytes in symbolic keys.
- **Boundary-taint check:** `Vm::capture_exec_snapshot` rejects `self.is_boundary_tainted()`.

### Round 2 Independent Review Fixes (All 10 Defects + Minor Notes)

1. **`rebind_effects` double-rebase (`state.rs`):** stopped mutating `rebound.effects` prior to calling `rebase(&remap)`, so single-pass rebase rewrites both `effects` and `heap.objects[].relocations` once (handles swaps `H1->H2, H2->H1` and upward shifts `H1->H2, H2->H3`).
2. **Bijection against surviving unmapped IDs (`state.rs`):** added `IdRemap::validate_bijective_against(&ProgramSnapshot)` checking collisions with surviving unmapped IDs across `heap_allocs`, `temps`, `shared`, `tasks`, `scopes`, `chans`, `locks`, `tables`, `gpu_buffers`, and `effects` (plus zero-ID checks for `effects`/`gpu_buffers`).
3. **`fat_cell_vtables` key remapping (`state.rs`):** `rebase` now remaps `fat_cell_vtables` keys via `remap.heap_allocs`.
4. **`TableInstance::arena_id` preservation (`state.rs`, `vm/snapshot.rs`):** `remap.tables` rewrites `TableInstance::table_id` (and `RelocTarget::TableHandle::table_id`) only, preserving `arena_id` and `HandleValue::table_id` in the arena namespace; `next_arena_id` is now computed from max `arena_id` across top-level and nested `PortableValue::Table` values (`+ 1`).
5. **`scrub_snapshot_secrets` digest consistency (`state.rs`):** clears `heap.content_sha256 = None` whenever any heap dirty page is scrubbed so `CowPageHeap::from_full_snapshot` succeeds.
6. **Zero-page allocation DoS cap (`heap.rs`, `codec.rs`):** `validate_dirty_pages` enforces `total_bytes <= MAX_SNAPSHOT_PAGES * SNAPSHOT_PAGE_SIZE` (256 MiB) across heap, GPU buffers, `materialize()`, and `apply_delta_snapshot()`.
7. **Fallible `CompactFrameBuf` decode (`parked.rs`, `vm/snapshot.rs`, `vm_bridge.rs`, `state.rs`):** added `CompactFrameBuf::try_decode`, `validate_compact_frame_snapshot`, and fallible `rebase_compact_frame_snapshot` invoked in `validate()`, `rebase()`, and `Vm::restore_exec_snapshot()`.
8. **`base_snapshot_id` & `capability_epoch` enforcement (`state.rs`, `codec.rs`):** full snapshots require `heap.base_snapshot_id == 0`; deltas require `heap.base_snapshot_id == parent_snapshot_id == base.header.snapshot_id`, GPU `base_snapshot_id == 0 || == parent_snapshot_id`, and matching `capability_epoch`.
9. **`TaskFrame` truncation & empty-`tables` dangling handle (`state.rs`):** `validate()` and `rebase()` reject `task_id > u32::MAX` via `u32::try_from`; dangling `RelocTarget::TableHandle` is rejected even when `tables` is empty.
10. **`Vm::restore_exec_snapshot` validation (`vm/snapshot.rs`):** added `validate_frame_against_module` (checking `locals.len() == func.locals.len()`), `base_depth <= top_depth`, `pending_start.{func_id,on_cancel,discard}`, `sc.cleanups` function IDs, and fallible `saved_frames` decode + frame validation.
11. **Minor notes fixed:** `vm_bridge.rs` returns `Err(LimitExceeded)` on overflowing scope `limit`/`running_limit` instead of widening to `None`; `HttpRequest` validates non-empty NUL-free `method`/`target`; `chans`/`locks` waiter/owner references are checked even when `scheduler` is `None`; `t.wait` and `t.lock_guards` targets are validated. (`slime_checkpoint.c`'s append-only provenance log is intentionally preserved on `restore_for_step` because `test_slime_checkpoint.c` seeks backward below `2000` and still queries `find_last_write` at `2050`.)

## Verification Results

### 1. C Checkpoint Ring (`runtime/slime-rt-checkpoint/`)

Commands:

```sh
cc -std=c11 -O2 -Wall -Wextra -Werror -pedantic \
  runtime/slime-rt-checkpoint/slime_checkpoint.c \
  runtime/slime-rt-checkpoint/test_slime_checkpoint.c -o /tmp/w04_ckpt_o2 && /tmp/w04_ckpt_o2

cc -std=c11 -O1 -g -fsanitize=address,undefined -fno-omit-frame-pointer \
  -Wall -Wextra -Werror -pedantic \
  runtime/slime-rt-checkpoint/slime_checkpoint.c \
  runtime/slime-rt-checkpoint/test_slime_checkpoint.c -o /tmp/w04_ckpt_asan
# macOS (Apple clang lacks LSan): ASAN_OPTIONS=detect_leaks=0:halt_on_error=1 UBSAN_OPTIONS=print_stacktrace=1:halt_on_error=1
# Linux x86-64:                    ASAN_OPTIONS=detect_leaks=1:halt_on_error=1 UBSAN_OPTIONS=print_stacktrace=1:halt_on_error=1
```

| Platform | Mode | 100 MiB populated 1-dirty pause | 256 MiB CoW seek p95 | Provenance | Result |
| :--- | :--- | :--- | :--- | :--- | :--- |
| macOS ARM64 (before) | `-O2` | `p50=0.093 ms p95=0.118 ms max=0.121 ms` | — | — | 2 contract bugs reproduced |
| macOS ARM64 (after) | `-O2 -Werror -pedantic` | **`p50=0.0010 ms p95=0.0020 ms`** (`< 1 ms`) | `0.001 ms` (`< 250 ms`) | PASS | PASS |
| macOS ARM64 (after) | ASan+UBSan (`detect_leaks=0`) | `p50=0.0030 ms p95=0.0120 ms` (`< 1 ms`) | `0.009 ms` (`< 250 ms`) | PASS | PASS |
| macOS ARM64 (after) | TSan (4 threads serialized + 4 independent rings) | — | — | — | `MACOS_TSAN_CKPT_OK` (0 races) |
| Linux x86-64 (after) | `-O2 -Werror -pedantic` | **`p50=0.0034 ms p95=0.0078 ms`** (`< 1 ms`) | `0.002 ms` (`< 250 ms`) | PASS | PASS |
| Linux x86-64 (after) | ASan+LSan (`detect_leaks=1`)+UBSan | `p50=0.0078 ms p95=0.0134 ms` (`< 1 ms`) | `0.019 ms` (`< 250 ms`) | PASS | PASS (0 leaks, 0 UB) |
| Linux x86-64 (after) | TSan (4 threads serialized + 4 independent rings) | — | — | — | PASS (0 races) |

(Note: TSan test harness `/tmp/w04_tsan_ckpt.c` was run on both macOS ARM64 and Linux x86-64 and deleted after verification.)

### 2. Rust Suites, 10,000/10,000 Random Trials, 100 MiB Pause & Cross-Chip Handoff

Commands (final post-merge run executed on Linux x86-64 against `f2e20845`):

```sh
python3 runtime/contracts/check_contracts.py --trusted-only
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked -p slime-vm --test w04_vm_exec_snapshot
cargo test --locked -p slime-replay --test w04_snapshot_suite -- --nocapture
cargo test --locked -p slime-llvm --test t14_native_record_link
bash tools/check_docs_codeblocks.sh
git diff --check
```

| Check | Platform | Observed Result |
| :--- | :--- | :--- |
| `check_contracts.py --trusted-only` | macOS ARM64 & Linux x86-64 (`376ced7f`) | PASS: `slime-rt-c (4126 / 8000 lines), inventory & witnesses verified, generated wrappers fresh` (ratchet `45,113`) |
| `cargo clippy --locked --workspace --all-targets -- -D warnings` | Linux x86-64 (`376ced7f`, Round 2) | PASS: 0 warnings, 0 errors |
| `cargo test --locked -p slime-vm --no-fail-fast` | Linux x86-64 (`376ced7f`, Round 2) | PASS: all 14 test binaries + doctests (`conc::parked::tests` 2/2, `w04_vm_exec_snapshot` 3/3) |
| `cargo test --locked -p slime-replay --test w04_snapshot_suite -- --nocapture` | Linux x86-64 (`376ced7f`, Round 2) | PASS: `8 passed; 0 failed` (`12.80s`); **10,000/10,000** bit-exact; `round2_review_regressions_all_ten_defects` PASS; 100 MiB delta pause **`p50=12 us p95=18 us`** (`< 1000 us`) |
| `cargo test --locked -p slime-replay --no-fail-fast` | Linux x86-64 (`376ced7f`, Round 2) | PASS: all 22 test binaries + doctests |
| `cargo test --locked -p slime-llvm --test t14_native_record_link` | Linux x86-64 (`376ced7f`, Round 2) | PASS: `2 passed; 0 failed` (`1.33s`) |
| `bash tools/check_docs_codeblocks.sh` | Linux x86-64 (`376ced7f`, Round 2) | PASS: `verified 95 slime code blocks (check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0)` |
| `cargo test --locked -p slime-vm --no-fail-fast` | macOS ARM64 (`1201c701`, Round 1) | PASS (exit 0) |
| `cargo test --locked -p slime-replay --no-fail-fast` | macOS ARM64 (`1201c701`, Round 1) | PASS (exit 0; `w04_snapshot_suite` 7/7 in `4.19s`; 100 MiB delta pause **`p50=3 us p95=3 us`** `< 1000 us`) |
| Cross-chip `ARM64 -> x86_64` | macOS ARM64 dump -> Linux x86-64 load | PASS: `w04_arm64.slmsnp01` (`1,099 bytes`, SHA-256 `4a6deeeac254e34fa83d0be6e34729c6d37726f359ed1c8a19b440e0f306477e`) loaded & continued bit-exact with matching step count |
| Cross-chip `x86_64 -> ARM64` | Linux x86-64 dump -> macOS ARM64 load | PASS (`0.02s` on `5e803e95`): `w04_x86_64.slmsnp01` (`1,098 bytes`, SHA-256 `91949c00ddd515d3e033698a66376614d5fceb603395b8cccac45cb0fcbc0c8d`) loaded & continued bit-exact with matching step count |

## Costs & Budget Impact

- **C runtime ratchet:** `runtime/slime-rt-checkpoint/slime_checkpoint.c` shrunk `393 -> 387` lines (`-6` lines); `slime-rt-c` remains `4,126 / 8,000` lines; full runtime ratchet passes at `45,113` (post-PR #123).
- **Compiler / default release binary:** `t14_default_release_links_zero_record_or_checkpoint_symbols` PASS; zero new Cargo dependencies added; `tools/ci_perf_baseline.json` untouched.
- **Snapshot pause cost:** 100 MiB populated (25,600 distinct 4 KiB pages) with 1 dirty page pauses in `p95=0.0020 ms` (macOS C `-O2`), `p95=0.0078 ms` (Linux C `-O2`), `p95=3 us` (macOS Rust Round 1), `p95=18 us` (Linux Rust Round 2) — all 55x–500x under the `1 ms` (`1000 us`) limit.

## Remaining Risks & Out-of-Scope Items

- **Owned `dyn` trait objects (`FatPtrMake`):** `rebase` remaps `fat_cell_vtables` keys alongside `heap_cells`, but `FatPtrMake` (`crates/slime-vm/src/calls/intrinsics.rs:320-323`) stores owned `data_id` as an untagged `Value::U64(hid)` inside a plain struct, so blind rewriting without MIR type metadata is intentionally avoided to prevent corrupting ordinary `u64` fields.
- **Native compiled stack-frame lowering:** Waiting VM tasks serialize and rebase portable S04 `CompactFrameBuf` frames; lowering suspended native LLVM/Cranelift machine stacks into portable S04 frames is outside W04's crates and remains open for native live-migration work orders.
- **Hardware GPU memory round-trip:** `GpuBufferSnapshot` captures, SHA-256 verifies, delta-diffs, materializes, and rebases GPU buffers and `GpuMathModeRecord` metadata, but live Metal/Vulkan/D3D12/WebGPU device buffer download/upload hooks are not wired yet.
- **Platforms not executed in this order:** Wasm32 and Windows x86-64 cross-chip runs were not executed (verified macOS ARM64 <-> Linux x86-64).
- **Mac Round 2 rerun paused per `#840` memory throttle:** Per coordinator directives `#840`/`#868`, all Round 2 verification runs (`check_contracts.py`, `clippy --locked --workspace --all-targets -- -D warnings`, full `slime-vm`, `w04_snapshot_suite`, full `slime-replay`, `t14_native_record_link`, `check_docs_codeblocks.sh`) executed on Linux x86-64 (`376ced7f`).
- **Scorecard scale targets not claimed here:** `A36` (`100,000` runs on 64 cores) and `A37` (`10,000` GPU forked worlds at `100x` CPU speedup / `100,000` copies) belong to downstream `W02`/`W03`/`W07`/`M04` orders.
