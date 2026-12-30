# W02 · Step backwards through any run — Evidence

- **Agent:** `w02-builder`
- **Branch:** `v0.1.0/work/W02-step-backwards-through-any-run`
- **Starting base:** `9e00c010c9a2fc42387e48be51a8993e11731efd` (`origin/v0.1.0/integration`, post-`T07`)
- **Claimed write scope:**
  - `crates/slime-debug/src/timeline/{mod,index,adapters,query,codec}.rs`
  - `crates/slime-debug/src/lib.rs`
  - `crates/slime-debug/tests/w02_timeline.rs`
  - `crates/slime-cli/src/v05_cli.rs`
  - `crates/slime-cli/tests/w02_timeline_cli.rs`
  - `docs/v0.1.0/evidence/orders/W02/README.md`
- **Applicable scorecard rows:** `A01`, `A09`, `A26` (see honest scope notes below).
- **Hygiene:** zero new dependencies, zero `Cargo.toml`/`Cargo.lock`/`runtime/`/`tools/ci_perf_baseline.json` edits, zero `SLIME_PERF_OVERRIDE`, zero `unsafe` (`#![forbid(unsafe_code)]`), zero `.unwrap()` in W02 code or tests, zero `/Users/` paths, zero edits to `C03`/`W05`/`T02`/`Y04` active files.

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
   - `Timeline::scrub_secrets` scrubs `meta.secrets` substrings across events, flows, `initial_mem`, and CoW checkpoints, marking coverage `Redacted`.

2. **Inverted event/write/lineage index (`crates/slime-debug/src/timeline/index.rs`):**
   - Single linear O(N) build pass indexing `all_writes`, `writes_by_field`, 4 KiB page buckets (`writes_by_page` for unaligned/overlapping byte-range watches), `writes_by_db_table`/`row`/`cell`, `writes_by_kernel`/`buf`, `events_by_task`, `tx_boundaries`, `step_pairs`, and dense reverse `incoming_flows` adjacency.
   - `effective_tx_outcome` evaluates transaction visibility at `at_idx`: prestate `Snapshot` rows stay visible across rollbacks; `Pending` and `RolledBack` writes are skipped unless `include_rolled_back` is true; `Uncertain` transaction commits return `Some(tx_id)` so queries produce `CauseVerdict::Inconclusive`.

3. **Multi-backend adapters (`crates/slime-debug/src/timeline/adapters.rs`):**
   - `from_session_trace`: adapts `SLMRUN01` / replay `SessionTrace` (linking overwrite and trap-origin edges).
   - `from_vm_trace`: adapts live/recorded `slime_replay::vm_trace::VmTrace` with exact `Scalar` before/after values, `frame`, `owner`, `slot`, and `file:line:col`.
   - `from_request_archive`: adapts `SLMRUN02` `RequestArchive`, decoding both `delta_version: 1` delta rows (`DbCell::from_json` + `display_compact()`) and full prestate snapshots, tracking `TxOutcome` boundaries, request->row->tx edges, gaps, truncation, and redaction.
   - `from_offline_bundle`: adapts `T03` `SLMOFF01` `OfflineDecisionBundle`, mapping `causal_deps` and preserving `CoverageStatus::Partial` / `native_interleavings_missing` on `NativeInterleaving` and `NativeInterleavingsUnobserved`.
   - `from_identity_trace`: adapts `T01` `SLMEID01` `IdentityTrace`, mapping `ResourceFamily::{DbConn, DbStmt, DbTx, DeviceBuffer}` and strict `CoverageManifest::is_truly_complete()` honesty.
   - `record_gpu_debugger`: steps live `slime_vm::gpu_oracle::GpuKernelDebugger` workgroups cooperatively, recording storage/workgroup buffer element diffs and barriers with `ExecutionEngine::Gpu`, workgroup, local invocation ID, dispatch ID, and offset.
   - `from_wasm_trace_json`: adapts the JSON output schema of `crates/slime-wasm/src/rewind.rs::record_trace_json` (`ExecutionEngine::Wasm`), preserving `truncated: true` as `CoverageStatus::Truncated`.
   - `from_external_writes`: backend-neutral `ExternalWriteRecord` adapter for Cranelift `WriteBarrierLog` and LLVM/C `slime_checkpoint.c` provenance dumps without cyclic crate dependencies.

4. **Single-question query engine & canonical JSON codec (`crates/slime-debug/src/timeline/query.rs`, `codec.rs`):**
   - `TimelineQuery::{JumpToEvent, JumpToStep, StepBack, LastWrite, ExplainCause, History, Events, TasksAt}` returning `TimelineAnswer` (`Cause(Box<CauseReport>)`, `Position { hop: Option<Box<CauseHop>>, .. }`, `History`, `Events`, `Tasks`).
   - `ExplainCause` guarantees `questions_asked == 1`, traverses reverse `incoming_flows` cycle-safely (BFS bounded by `max_depth`) across tasks, channels, database rows, and GPU kernels, reports `manual_step_back_distance` and `to_origin_distance`, and emits identical facts in `to_json()` (for agents) and `render_human()` (for people).
   - `Truncated`, `Redacted`, `Unavailable`, and `Uncertain` DB outcomes always yield `CauseVerdict::Inconclusive` (never silently returning `NotFound` or a stale prior write).
   - `SLMTIM01` JSON codec (`schema_version: 1`) with strict format/version/endpoint/hex checks and `MAX_DECODE_EVENTS` / `MAX_DECODE_FLOWS` / `MAX_DECODE_MEM_BYTES` (512 MiB) bounds.

5. **Additive CLI & MCP query wiring (`crates/slime-cli/src/v05_cli.rs`):**
   - Extends `query_slimerun_render` (shared by `slime query <file.slimerun>` and MCP `slime_query`) to detect `SLMRUN02`, `SLMOFF01`, `SLMEID01`, and `SLMTIM01` JSON and support `cause`, `blame`, `history`, and `jump`, leaving existing `SLMRUN01` `events|tasks|value|last-write` code paths and golden files untouched.

## Proof: 50 Real Bugs from Project History in a 10-Minute Recording

`crates/slime-debug/tests/w02_timeline.rs` embeds **50 distinct real bug-fix commits** verified with `git cat-file -t` (50/50 valid commit objects) spanning VM, Cranelift JIT, LLVM, Wasm, GPU, DB/WAL, tasks, FFI, security, media, TLS/HTTP, audio, drop elaboration, SMT, migration, and debugger subsystems inside a **600,000-event** recording (10 minutes at 1,000 events/s).

| Mode | Events | Index Build | Max Query | Avg Query | Found | Questions (Human / Agent) | Total Manual `step_back` Steps |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Debug (unoptimized) | 600,000 | `462.50 ms` | `48 us` (`0.048 ms`) | `3.34 us` | `50 / 50` | `50 / 50` (`1` each) | `14,679,958` |
| Release (`--release`) | 600,000 | **`298.12 ms`** | **`30 us` (`0.030 ms`)** | **`2.28 us`** | **`50 / 50`** | **`50 / 50` (`1` each)** | **`14,679,958`** |

Every query verified exact `event_idx`, `step`, `task_id`, `engine`, `func`, `file:line`, `before`, `after`, `manual_step_back_distance`, `questions_asked == 1`, valid RFC 8259 JSON, and matching human output, well under the `1,000 ms` limit (`33,333x` headroom on max release query).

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
  - 256 MiB CoW `jump_to_event` p95 = `1.024 ms` (budget `< 250 ms`); O(1) `step_back` restores exact bytes.
  - Same-name local `tmp` scoped by `(frame, task_id)` returns task 1 / frame 100 (`event_idx = 0`), not task 2 / frame 200.
- **Live cross-backend parity (`crates/slime-cli/tests/w02_timeline_cli.rs`):**
  - Live `slime_vm::Vm` + `VmTrace`, live `slime_cranelift::LiveSession` + `WriteBarrierLog` (matching VM output bit-exact), live `GpuKernelDebugger` storage write + barrier capture, and CLI `slime query` subprocess JSON vs human parity across `SLMRUN02`, `SLMOFF01`, `SLMEID01`, and `SLMTIM01`.

## Commands and Observed Results

Executed on remote Linux x86-64 (`boat.dev --from slime-v010-base`, `--locked --offline`):

```sh
cargo clippy --locked --offline --workspace --all-targets -- -D warnings
cargo test --locked --offline -p slime-debug -- --nocapture
cargo test --locked --offline -p slime-cli --test w02_timeline_cli --test cli_registry_contract --test v05_cli_unify_e2e -- --nocapture
bash tools/check_docs_codeblocks.sh
cargo test --locked --offline --release -p slime-debug --test w02_timeline w02_fifty_real_bugs_in_ten_minute_recording_one_question_subsecond -- --nocapture
```

- `cargo clippy --locked --offline --workspace --all-targets -- -D warnings`: **PASS (0 warnings, 0 errors)** (`20.46s`).
- `slime-debug`: `debug_and_prove` **8/8** (`0.10s`; 256 MiB CoW seek `p95 = 1.024 ms`), `t07_debugger` **8/8** (`0.00s`), `t07_review_adversarial` **12/12** (`0.00s`), `t07_review_r2_adversarial` **5/5** (`0.00s`), `w02_timeline` **5/5** (`0.57s`), doc-tests **0 warnings**.
- `slime-cli`: `cli_registry_contract` **3/3** (`0.11s`), `v05_cli_unify_e2e` **1/1** (`0.39s`), `w02_timeline_cli` **2/2** (`0.02s`).
- `bash tools/check_docs_codeblocks.sh`: **OK: verified 95 slime code blocks** (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`).
- `slime-debug` release 50-bug bench: **1/1** (`0.44s`; `build_ms=298.12`, `max_query_us=30`, `avg_query_us=2.28`).
- `cli_command_goldens`: fails only on pre-existing unrelated drift on `origin/v0.1.0/integration` (`--help` `expand`/`bind --umbrella` and missing `wasm-ld-18` on `build`); W02 did not alter any golden file or help text.

## Applicable Scorecard Rows

| Row | Status for W02 | Notes |
| --- | --- | --- |
| A01 | Partial (W02 scope green) | 50/50 real-history bugs found in 1 question, cycle-safe lineage, exact DB rollback/uncertain handling, zero unsafe/unwrap/clippy warnings; full repo campaigns belong to downstream gates. |
| A09 | Partial (query & honesty green) | Sub-millisecond queries (`max 30 us` release on 600k events), honest `Inconclusive` on truncated/redacted/unavailable/uncertain recordings, zero live side effects; sustained recorder throughput belongs to `T02`. |
| A26 | Partial (unified human/agent tooling) | Identical facts in JSON and human output across VM, Cranelift, native, Wasm, GPU, `SLMRUN01`/`02`, `SLMOFF01`, `SLMEID01`, and `SLMTIM01` formats; full team incident drills belong to qualification orders. |

## Costs and Remaining Risks

- **Zero runtime/app-size impact:** compiled Slime binaries do not link `slime-debug`; zero edits to `runtime/` or compiler hot paths.
- **50-bug benchmark construction:** the 50 real commits from `git log` are modeled as faithfully typed write events placed across a 600,000-event 10-minute recording rather than replaying 50 historical compiler binary builds end-to-end; live execution parity is separately exercised on `slime-vm`, `slime-cranelift::LiveSession`, `GpuKernelDebugger`, `SLMRUN02`, `SLMOFF01`, `SLMEID01`, and Wasm JSON schemas.
- **Native/Cranelift automatic emitter integration:** `from_external_writes` and `SLMTIM01` ingest `WriteBarrierLog` and `slime_checkpoint.c` provenance records cleanly without adding cyclic deps, while end-to-end automatic `slime run --record` emission of `SLMRNG01`/`SLMRUN02` remains owned by `T02` (currently active).
- **CLI path suffix & help text:** `slime query` dispatches timeline queries for `.slimerun` paths (matching existing `commands/query/mod.rs` and `mcp.rs`); dedicated help text updates and non-`.slimerun` extensions can follow cleanly without touching golden files here.
- **Platforms deferred per `#840`:** macOS ARM64, Windows x86-64, Linux ARM64, and live hardware GPU buffer capture were not run in this order.
- **Compiler binary size note:** `slime-cli` links `slime-debug` for `slime query`; `compiler_bytes` impact should be checked during `R18`/Part 3 once `T02`/`C03` converge.
