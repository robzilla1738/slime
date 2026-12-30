# W02 · Step backwards through any run — Evidence

- **Agent:** `w02-builder`
- **Branch:** `v0.1.0/work/W02-step-backwards-through-any-run`
- **Starting base:** `9e00c010c9a2fc42387e48be51a8993e11731efd` (`origin/v0.1.0/integration`, post-`T07`); Round 2 tested after merging `origin/v0.1.0/integration` @ `7d09e3f4` (post-`Y04`), and final PR submission merges latest `origin/v0.1.0/integration` (`c5cbf6dd`, post-PR #150 `61686643` + `T02`).
- **Claimed write scope:**
  - `crates/slime-debug/src/timeline/{mod,index,adapters,query,codec}.rs`
  - `crates/slime-debug/src/lib.rs`
  - `crates/slime-debug/tests/w02_timeline.rs`
  - `crates/slime-cli/src/v05_cli.rs`
  - `crates/slime-cli/tests/w02_timeline_cli.rs`
  - `docs/v0.1.0/evidence/orders/W02/README.md`
- **Applicable scorecard rows:** `A01`, `A09`, `A26` (see honest scope notes below).
- **Hygiene:** zero new dependencies, zero `Cargo.toml`/`Cargo.lock`/`runtime/`/`tools/ci_perf_baseline.json` edits, zero `SLIME_PERF_OVERRIDE`, zero `unsafe` (`#![forbid(unsafe_code)]`), zero `.unwrap()` in W02 code or tests, zero `/Users/` paths, zero edits to `C03`/`W05`/`T02`/`Y04`/`X07` active files.

## Host and Toolchain

- **Remote Linux x86-64 (`boat.dev --from slime-v010-base`, sandbox deleted after verification):**
  - OS/kernel: `Linux 7.0.0-44-generic #44~24.04.1-Ubuntu SMP PREEMPT_DYNAMIC x86_64` (8 vCPU, 16 GB RAM)
  - Toolchain: `rustc 1.101.0 (4fe83d837 2026-12-22)`, `cargo 1.101.0 (6b5fa4792 2026-12-16)`
- **Local macOS builds:** zero run, per the `#840` host memory throttle.

## Changes Delivered

1. **Unified bidirectional timeline & O(1) undo cursor (`crates/slime-debug/src/timeline/mod.rs`, exposed via `crates/slime-debug/src/lib.rs`):**
   - `Timeline`, `TimelineMeta`, `TimelineEvent`, `EventKind` (with `Write(Box<WriteMeta>)` keeping non-write events compact), `DbRowMeta` / `DbRowOp` / `DbTxOutcome`, `KernelMeta`, `ValueFlowEdge` / `FlowKind`, `CoverageStatus` (`Complete`, `Partial`, `Truncated`, `Redacted`, `Unavailable`), `TimelineTarget` (with `TimelineTarget::parse` for fields, byte ranges `addr:len`/`0x...:len`, `db:<table>#<row>[.<col>]`, `kernel:<name>[#<dispatch>]:<buf>[<off>]`, `event:<idx>`, `*`), and `TimelineError`.
   - Reuses `slime_replay::identity::{ExecutionEngine, InconclusiveReason}`, `slime_replay::vm_trace::Scalar`, and `crate::checkpoint::{PagedMemory, SourceLoc, TrapKind, PAGE_SIZE}`.
   - `TimelineCursor`: `jump_to_event` (CoW 4 KiB dirty-page checkpoint ring with periodic keyframes), `jump_to_step` (binary search), `step_forward`, O(1) `step_back` using recorded `prev_bytes` undo deltas (checkpoint fallback when absent), `step_back_n`, and `run_backward_until`.
   - `TimelineTarget::parse` round-trips trailing `@t<task>`, `@f<frame>`, and `@o<owner>` scopes emitted by `label()` (preserving literal leading `@` field names).
   - `Timeline::rebuild_index` rebuilds both `self.checkpoints` and `self.index` after mutations to `events`, `flows`, or `initial_mem`.
   - `Timeline::scrub_secrets` always scrubs `ev.is_secret` and `EventKind::Cap { is_secret: true }` payloads even when `meta.secrets` is empty, scrubs metadata (`field_path`, `loc`, `call_stack`, `db`, `kernel`, `channel`, `cap`, `DbTxBoundary`, `Note`, `KernelBarrier`, `flows`), scans `initial_mem` and keyframe `full_pages` across 4 KiB page boundaries via `scrub_paged_memory_spanning`, rebuilds CoW checkpoints, and flips `coverage` to `Redacted` whenever `scrubbed > 0`.

2. **Inverted event/write/lineage index (`crates/slime-debug/src/timeline/index.rs`):**
   - Single linear O(N) build pass indexing `all_writes`, `writes_by_field`, 4 KiB page buckets (`writes_by_page` for unaligned/overlapping byte-range watches), `writes_by_db_table`/`row`/`cell`, `writes_by_kernel`/`buf`, `events_by_task`, `tx_boundaries`, `step_pairs`, and dense reverse `incoming_flows` adjacency.
   - `effective_tx_outcome` evaluates transaction visibility at `at_idx`: prestate `Snapshot` rows stay visible across rollbacks; `Pending` and `RolledBack` writes are skipped unless `include_rolled_back` is true; `Uncertain` transaction commits return `Some(tx_id)` so queries produce `CauseVerdict::Inconclusive`.
   - `history()` checks `matches!(self.accept_write(ev, to_idx, include_rolled_back), Some(None))` so `Uncertain` DB writes are excluded when `include_rolled_back == false`.

3. **Multi-backend adapters (`crates/slime-debug/src/timeline/adapters.rs`):**
   - `from_session_trace`: adapts `SLMRUN01` / replay `SessionTrace` (linking overwrite and trap-origin edges).
   - `from_vm_trace`: adapts live/recorded `slime_replay::vm_trace::VmTrace` with exact `Scalar` before/after values, `frame`, `owner`, `slot`, and `file:line:col`.
   - `from_request_archive`: adapts `SLMRUN02` `RequestArchive`, decoding both real `StagedWrite` `"writes"` payloads (`StagedWrite::from_json`) and `delta_version: 1` `"tables"` (`DbCell::from_json` + `display_compact()`, handling `delete`/`remove`, `update`/`upsert`, `snapshot`, `put`/`insert`), avoiding `tx_id = 0` collisions on handle-less `TxCommitIntent`/`TxOutcome`, tracking `TxOutcome` boundaries, request->row->tx edges, and marking `CoverageStatus::Partial` on `!complete`, `dropped_events > 0`, `dropped_bytes > 0`, `excluded_requests > 0`, or `RecordGap`.
   - `from_offline_bundle`: adapts `T03` `SLMOFF01` `OfflineDecisionBundle`, mapping `causal_deps`, marking failed (`Err`) DB writes as `DbTxOutcome::RolledBack` with `Trap` + `TrapOrigin` on `failing_seq`/`Err`, and preserving `CoverageStatus::Partial` / `native_interleavings_missing` on `NativeInterleaving` and `NativeInterleavingsUnobserved`.
   - `from_identity_trace`: adapts `T01` `SLMEID01` `IdentityTrace`, reserving root task IDs so child `spawn_path` tasks never collide, dispatching `OperationKind` honestly (`LocalStore`/`TxPrestate`/`TxCommitIntent` -> `Write`, `TxOutcome` -> `DbTxBoundary`, `ChanSend`/`ChanRecv` -> `ChannelTransfer`, `CapCall`/`FsMetaRef`/`Cancel` -> `Cap`, others -> `Note`), deriving `tx_id` from `handle.pack()`, and enforcing `CoverageManifest::is_truly_complete()`.
   - `record_gpu_debugger`: steps live `slime_vm::gpu_oracle::GpuKernelDebugger` workgroups cooperatively, keying overwrite lineage by `(space, buffer, offset)` (keeping `storage` and `workgroup` separate), using one monotonic step counter across writes and barriers, and expanding `(None, OracleValue::Array)` element-wise.
   - `from_wasm_trace_json`: adapts the JSON output schema of `crates/slime-wasm/src/rewind.rs::record_trace_json` (`ExecutionEngine::Wasm`), preserving `caps[]`, linking `TrapOrigin` only within the same `task_id`, marking `truncated: true` as `CoverageStatus::Truncated`, and marking compile-error / silent-failure JSON (`ok: false, events: [], trap: null`) as `CoverageStatus::Unavailable`.
   - `from_external_writes`: backend-neutral `ExternalWriteRecord` adapter for Cranelift `WriteBarrierLog` and LLVM/C `slime_checkpoint.c` provenance dumps without cyclic crate dependencies.

4. **Single-question query engine & canonical JSON codec (`crates/slime-debug/src/timeline/query.rs`, `codec.rs`):**
   - `TimelineQuery::{JumpToEvent, JumpToStep, StepBack, LastWrite, ExplainCause, History, Events, TasksAt}` returning `TimelineAnswer` (`Cause(Box<CauseReport>)`, `Position { hop: Option<Box<CauseHop>>, .. }`, `History`, `Events`, `Tasks`, `Error { code, detail }` for out-of-range `JumpToEvent`/`StepBack`).
   - `ExplainCause` guarantees `questions_asked == 1`, traverses reverse `incoming_flows` cycle-safely (BFS bounded by `max_depth`) across tasks, channels, database rows, and GPU kernels, picks the earliest causal root by `(step, event_idx)` (preferring writes), sets `origin_truncated: true` and `origin_write: None` when `max_depth` cuts off traversal, surfaces `db_tx_outcome` on every DB hop, reports `manual_step_back_distance` and `to_origin_distance`, and emits matching facts in `to_json()` and `render_human()` (including `db_tx_id`, `db_tx_outcome`, `kernel_dispatch`, `origin:`, `to_origin=`, `origin_truncated=true`, `stack:`, and chain `before -> after`).
   - `Partial` coverage returns `CauseVerdict::Inconclusive` on misses (never `NotFound`), while `Truncated`, `Redacted`, `Unavailable`, and `Uncertain` DB outcomes always yield `CauseVerdict::Inconclusive`.
   - `SLMTIM01` JSON codec (`schema_version: 1`) encodes/decodes non-zero `initial_mem` pages via `initial_pages`, strictly validates `idx == fallback_idx`, `u32` ranges, `trap_kind`, `mem_len`, `note`, and optional field types (`db`, `kernel`, `stack`, `prev_hex`, `new_hex`, etc.), and enforces `MAX_DECODE_EVENTS` / `MAX_DECODE_FLOWS` / `MAX_DECODE_MEM_BYTES` (512 MiB) bounds.

5. **Additive CLI & MCP query wiring (`crates/slime-cli/src/v05_cli.rs`):**
   - Extends `query_slimerun_render` (shared by `slime query <file.slimerun>` and MCP `slime_query`) to detect `SLMRUN02`, `SLMOFF01`, `SLMEID01`, and `SLMTIM01` JSON (trimming leading ASCII whitespace and parsing JSON `"format": "SLMTIM01"` rather than checking byte 0) and support `cause`, `blame`, `history`, and `jump`, leaving existing `SLMRUN01` `events|tasks|value|last-write` code paths and golden files untouched.

## Proof: 50 Real Bugs from Project History in a 10-Minute Recording

`crates/slime-debug/tests/w02_timeline.rs` embeds **50 distinct real bug-fix commits** verified with `git cat-file -t` (50/50 valid commit objects) AND **50/50 file paths** verified against `git show --stat` / `--name-only` (`checked=50 bad=0`) spanning VM, Cranelift JIT, LLVM, Wasm, GPU, DB/WAL, tasks, FFI, security, media, TLS/HTTP, audio, drop elaboration, SMT, migration, and debugger subsystems inside a **600,000-event** recording (10 minutes at 1,000 events/s). *(Note: `func`, `line`, `field`, `before`, and `after` values are modeled synthetic write events rather than replaying 50 historical compiler builds.)*

| Mode | Events | Index Build | Max Query | Avg Query | Found | Questions (Human / Agent) | Total Manual `step_back` Steps |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Debug (Round 2) | 600,000 | `836.53 ms` | `91 us` (`0.091 ms`) | `6.02 us` | `50 / 50` | `50 / 50` (`1` each) | `14,679,958` |
| Release (`--release`, Round 2) | 600,000 | **`336.37 ms`** | **`34 us` (`0.034 ms`)** | **`3.82 us`** | **`50 / 50`** | **`50 / 50` (`1` each)** | **`14,679,958`** |

Every query verified exact `event_idx`, `step`, `task_id`, `engine`, `func`, `file:line`, `before`, `after`, `manual_step_back_distance`, `questions_asked == 1`, valid RFC 8259 JSON, and matching human output, well under the `1,000 ms` limit (`29,411x` headroom on max release query).

## Failing vs Passing Controls

- **Cross-boundary lineage:** Trap at `event:5` traces backward in one question (`chain.len() == 6`) through `ExecutionEngine::Gpu` (`apply_tax#7:totals[42]`) -> `db_row_write` (`db:orders#42.total`, `tx_id=77`) -> `channel_handoff` (`discounts`) -> `task_spawn` -> `parent_init` (`order.raw_discount`).
- **Database rollback & uncertain commit (wire-encoded `SLMRUN02` round-trip):**
  - Default committed query skips rolled-back tx (`h_roll`) and returns committed tx (`h_commit`).
  - `include_rolled_back: true` surfaces `h_roll`.
  - Querying at `at_event = 2` (before `TxOutcome`) falls back to the `TxPrestate` snapshot (`event_idx = 0`), never exposing uncommitted writes.
  - `Uncertain` tx outcome returns `CauseVerdict::Inconclusive` (never committed, never `NotFound`).
- **Failing controls:**
  - `Truncated` Wasm `rewind.rs` JSON -> `Inconclusive`; complete Wasm JSON -> `Found` with trap lineage.
  - `Redacted` `SLMEID01` identity trace (library and CLI subprocess) -> `Inconclusive`.
  - `SLMOFF01` with `NativeInterleavingsUnobserved` -> preserves `CoverageStatus::Partial` and `native_interleavings_missing == true`.
  - Cyclic causal flow (`0 <-> 1`) -> terminates cleanly (`chain.len() == 2`).
  - Invalid/unknown-version/oversized-`mem_len` (`999999999999`) `SLMTIM01` JSON -> rejected with `Err`.
  - `scrub_secrets()` removes `TOP_SECRET_999` from JSON export and CoW memory pages and marks coverage `Redacted`.
- **Byte-range overlap, 256 MiB CoW seek, and frame isolation:**
  - Unaligned 3-byte write at `1026..1029` matches watch `1024:4` (prev bytes `0x334400`); adjacent `1028..1032` does not.
  - 256 MiB CoW `jump_to_event` p95 = `1.621 ms`, p50 = `1.345 ms` (budget `< 250 ms`); O(1) `step_back` restores exact bytes.
  - Same-name local `tmp` scoped by `(frame, task_id)` returns task 1 / frame 100 (`event_idx = 0`), not task 2 / frame 200.
- **Live cross-backend parity (`crates/slime-cli/tests/w02_timeline_cli.rs`):**
  - Live `slime_vm::Vm` + `VmTrace`, live `slime_cranelift::LiveSession` + `WriteBarrierLog` (matching VM output bit-exact), live `GpuKernelDebugger` storage write + barrier capture, and CLI `slime query` subprocess JSON vs human parity across `SLMRUN02`, `SLMOFF01`, `SLMEID01`, and `SLMTIM01`.
- **Round 2 regressions (all 13 `#1091` blind-review defects):**
  - `SLMRUN02` `StagedWrite` `"writes"` payloads indexed (library & CLI subprocess); `delta` `"delete"` -> `DbRowOp::Remove` and `"upsert"` -> `DbRowOp::Update`; handle-less `TxCommitIntent`/`TxOutcome` never collide with `tx_id = 0`.
  - `dropped_events`, `dropped_bytes`, `excluded_requests`, and `RecordGap` mark `CoverageStatus::Partial` and yield `Inconclusive` on misses (never `NotFound`).
  - `History` with `include_rolled_back: false` excludes `Uncertain` DB transactions; CLI `history` surfaces distinct `db_tx_outcome` (`committed` vs `rolled_back`) in both JSON and human output.
  - `SLMTIM01` preserves non-zero `initial_mem` pages (`SEED_MEM_BYTES`) and rejects `"mem_len": "bad"`, `u32` overflow (`4294967296`), `idx` mismatch, bogus `trap_kind`, `"prev_hex": 123`, and `"db": "not_an_object"`.
  - `scrub_secrets` scrubs `ev.is_secret` with empty `meta.secrets`, page-boundary-spanning secrets (`SPAN_BOUNDARY_KEY`), `loc`/`call_stack`/`channel` metadata, and flips `coverage` to `Redacted`.
  - Wasm compile-error JSON (`ok: false, events: [], diagnostics: [...]`) -> `Unavailable`/`Inconclusive`; `caps[]` preserved; `TrapOrigin` scoped to matching `task_id`.
  - `SLMOFF01` failed DB write (`Err(TrapCode::Panic)`) marked `RolledBack` with `Trap` + `TrapOrigin` (`failing_seq`).
  - `SLMEID01` preserves distinct child task IDs (`spawn_path`) and non-write `EventKind`s (`ChannelTransfer`, `Cap`, `DbTxBoundary`).
  - `ExplainCause` selects earliest causal root by `(step, event_idx)`, marks `origin_truncated: true` / `origin_write: None` on `max_depth` cutoff, and `render_human()` includes `origin:`, `kernel_dispatch=`, `stack:`, and `to_origin=`.
  - `JumpToEvent(99)` and `StepBack(99, 1)` return `TimelineAnswer::Error { code: "E_EVENT_OOB", .. }`; `TimelineTarget::parse(&scoped.label())` round-trips `@t`/`@f`/`@o`; `rebuild_index()` refreshes CoW checkpoints.
  - CLI accepts `SLMTIM01` JSON with leading whitespace (`"  \\n\\t{..."`).
  - Live `GpuKernelDebugger` separates `storage:shared_name[0]` and `workgroup:shared_name[0]` lineage and emits strictly monotonic steps across writes and barriers.

## Commands and Observed Results

Executed on remote Linux x86-64 (`boat.dev --from slime-v010-base`, Round 2 commit `9ca7c1e6` + `w02_timeline.rs` `covered_families` `BTreeSet` fix, `--locked --offline`; sandbox deleted after run):

```sh
cargo test --locked --offline -p slime-debug -- --nocapture
cargo test --locked --offline -p slime-cli --test w02_timeline_cli --test cli_registry_contract --test v05_cli_unify_e2e -- --nocapture
cargo clippy --locked --offline --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
cargo test --locked --offline --release -p slime-debug --test w02_timeline w02_fifty_real_bugs_in_ten_minute_recording_one_question_subsecond -- --nocapture
```

- `slime-debug`: `debug_and_prove` **8/8** (`0.16s`; 256 MiB CoW random seek `p95 = 1.621 ms`, `p50 = 1.345 ms`), `t07_debugger` **8/8** (`0.00s`), `t07_review_adversarial` **12/12** (`0.00s`), `t07_review_r2_adversarial` **5/5** (`0.00s`), `w02_timeline` **7/7** (`0.98s`; debug 600k bench `build_ms=836.53`, `max_query_us=91`, `avg_query_us=6.02`), doc-tests **0 warnings**.
- `slime-cli`: `cli_registry_contract` **3/3** (`0.19s`), `v05_cli_unify_e2e` **1/1** (`0.95s`), `w02_timeline_cli` **3/3** (`0.07s`).
- `cargo clippy --locked --offline --workspace --all-targets -- -D warnings`: **PASS (0 warnings, 0 errors)** (`52.77s`).
- `bash tools/check_docs_codeblocks.sh`: **OK: verified 95 slime code blocks** (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`).
- `slime-debug` release 50-bug bench: **1/1** (`0.49s`; `build_ms=336.37`, `max_query_us=34`, `avg_query_us=3.82`).
- `cli_command_goldens`: fixed on `origin/v0.1.0/integration` in PR #150 (`61686643`), unrelated to W02 (merged prior to submitting Round 2); W02 did not alter any golden file or help text.

## Applicable Scorecard Rows

| Row | Status for W02 | Notes |
| --- | --- | --- |
| A01 | Partial (W02 scope green) | 50/50 real-history bugs found in 1 question, cycle-safe lineage, exact DB rollback/uncertain handling, zero unsafe/unwrap/clippy warnings; full repo campaigns belong to downstream gates. |
| A09 | Partial (query & honesty green) | Sub-millisecond queries (`max 34 us` release on 600k events), honest `Inconclusive` on partial/truncated/redacted/unavailable/uncertain recordings, zero live side effects; sustained recorder throughput belongs to `T02`. |
| A26 | Partial (unified human/agent tooling) | Identical facts in JSON and human output across VM, Cranelift, native, Wasm, GPU, `SLMRUN01`/`02`, `SLMOFF01`, `SLMEID01`, and `SLMTIM01` formats; full team incident drills belong to qualification orders. |

## Costs and Remaining Risks

- **Zero runtime/app-size impact:** compiled Slime binaries do not link `slime-debug`; zero edits to `runtime/` or compiler hot paths.
- **50-bug benchmark construction:** the 50 real commits from `git log` and their 50 modified file paths are verified directly against git (`checked=50 bad=0`), while `func`/`line`/`field`/`before`/`after` values are modeled as faithfully typed synthetic write events placed across a 600,000-event 10-minute recording rather than replaying 50 historical compiler binary builds end-to-end; live execution parity is separately exercised on `slime-vm`, `slime-cranelift::LiveSession`, `GpuKernelDebugger`, `SLMRUN02`, `SLMOFF01`, `SLMEID01`, and Wasm JSON schemas.
- **Native/Cranelift automatic emitter integration:** `from_external_writes` and `SLMTIM01` ingest `WriteBarrierLog` and `slime_checkpoint.c` provenance records cleanly without adding cyclic deps, while end-to-end automatic `slime run --record` emission of `SLMRNG01`/`SLMRUN02` landed in `T02` (`c5cbf6dd`).
- **CLI path suffix & help text:** `slime query` dispatches timeline queries for `.slimerun` paths (matching existing `commands/query/mod.rs` and `mcp.rs`); dedicated help text updates and non-`.slimerun` extensions can follow cleanly without touching golden files here.
- **Platforms deferred per `#840`:** macOS ARM64, Windows x86-64, Linux ARM64, and live hardware GPU buffer capture were not run in this order.
- **Compiler binary size note:** `slime-cli` links `slime-debug` for `slime query`; `compiler_bytes` impact is being profiled in Part 3 (`#1095`).
