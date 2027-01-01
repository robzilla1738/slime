# G07 · Fuse stages and reuse resident memory

- **Branch:** `v0.1.0/work/G07-fuse-stages-and-reuse-resident-memory`
- **Base commit:** `f6591a3c700abdee43e877df3e24d12b889654ad` (`origin/v0.1.0/integration`, post-`M02`/`X10`)
- **Latest integration checked:** `aefd1c005f5229a96f7e0a4e490e9ee014c87a7c` (integration branch frozen per `#1655` — PR #188 stays unmerged on branch during freeze)
- **Host / Toolchain:** E2B `slime-linux-x64-v2` (Linux x86-64, 4 vCPU, 7.5 GiB free RAM), `rustc 1.101.0 (4fe83d837 2026-12-22)`, `Ubuntu clang 23.1.8` (no physical GPU in E2B; zero local Mac Cargo builds; zero `boat.dev` commands)

## Summary

G07 adds typed compute-graph execution planning, pure-stage fusion, verified MIR kernel synthesis, working-set tiling/streaming/multi-device sharding, queue-overlap assignment, liveness-based scratch coloring with concurrency interference, exact barrier emission, deferred first-observable-failure reporting across fused pipelines, and direct resident compute-to-render handoffs with zero implicit full readbacks, zero intervening host copies, and zero per-frame allocations. While benchmarking real LLVM-compiled fused pipelines against hand-fused C, we also extended `slime-llvm`'s `compute_defer_canon_nan` so pure scalar `f32`/`f64` arithmetic functions canonicalize NaN once at `Terminator::Return` instead of after every intermediate op while preserving raw signaling-NaN bit patterns on pass-through and `Call`-assigned returns.

### Files changed

All new and modified files stay strictly under the 1,500-line ceiling (`slime-mir`: `fuse_mir.rs` 484, `mod.rs` 657, `plan.rs` 1,263, `plan_memory.rs` 737; `slime-gpu`: `backend.rs` 785, `resources/mod.rs` 1,153, `resources/submit.rs` 522; `slime-vm`: `compute_graph_plan.rs` 1,347; `slime-llvm`: `facts/proved.rs` 1,258; tests/example: `g07_resident_render.rs` 522, `g07_canon_nan_call_dst.rs` 203, `g07_fusion_and_memory.rs` 1,370, `g07_native_bench.rs` 498).

| File | Role |
| --- | --- |
| `crates/slime-mir/src/graph/plan.rs` | `plan_execution`, `ExecutionLimits`, `PlanOptions`, `ReductionTree`, `FusionRejectReason`, `FusionReport`, `StageKind`, `PlannedStage`, `TilePlan`, `DeviceShard`, `StageBarrier`, `ScratchPlan`, `callback_may_trap` (reusing authoritative `crates/slime-mir/src/ops/table.rs` specs). Purity validation runs first; merges keep topological member order and preserve `root_node` across `Filter -> Map` chains; `GraphOp::Scatter` always reports `may_trap = true`; `PrefixScan`/`Reduce` check both input and output integer element types; `unfused_transient_bytes` and `reused_only_peak_bytes` exclude `sb_dsts` and `direct_render_bufs` for strict apples-to-apples comparisons. |
| `crates/slime-mir/src/graph/plan_memory.rs` | Checked buffer sizing, working-set tiling/streaming/sharding (`saturating_mul` in `build_shards` near `u64::MAX` + unit test), greedy largest-first liveness scratch coloring with temporal + cross-queue concurrency interference, apples-to-apples `unfused_transient_bytes` / `reused_only_peak_bytes` / `fused_peak_bytes` reporting, and explicit `RAW`/`WAR`/`WAW` barrier emission across buffers and reused scratch slots. |
| `crates/slime-mir/src/graph/fuse_mir.rs` | `synthesize_fused_mir`: fuses eligible multi-block pure `Map`/`Zip` chains (when `!requires_trap_deferral` and every `external_inputs` handle is referenced by a member's `Map.input`/`Zip.inputs`) into verified MIR functions (`verify_module`), copying arguments into fresh locals, preserving every statement's original `Span`, and qualifying symbols with the sanitized graph name (`__slime_fused_<graph>_<stage>`). |
| `crates/slime-mir/src/graph/mod.rs` | Re-exports `plan`, `plan_memory`, and `fuse_mir` public APIs. |
| `crates/slime-gpu/src/resources/mod.rs`, `submit.rs` | Adds `BufferUsage::VERTEX` (`1 << 7`), `BufferUsage::INDIRECT` (`1 << 8`), `GpuResourceTracker::buffer_desc`, and `GpuResourceTracker::encode_render_pass` (sharing `encode_bindings` with `encode_dispatch` so pure `VERTEX` buffers render cleanly at binding 0 while compute `encode_dispatch` continues to require `STORAGE || UNIFORM`). |
| `crates/slime-gpu/src/backend.rs`, `lib.rs` | Adds default `GpuBackendDriver::submit_render` (`E_GPU_UNSUPPORTED`), `GpuTransferStats`, `GpuExecutionSession::transfer_stats`, and `GpuExecutionSession::render_from_buffer` (validates `BufferUsage::VERTEX`, uses `encode_render_pass`, cancels encoders on `encode_dispatch`/`encode_render_pass` errors, resolves exact `RAW` barrier, increments `renders`, and charges zero readback/upload bytes). |
| `crates/slime-vm/src/compute_graph.rs`, `compute_graph_plan.rs`, `lib.rs` | `execute_planned_graph`, `reduce_with_tree`, `TransferMetrics`, and `ResidentLoopSession`. Executes through reusable scratch slots, invokes `fused_mir_fn` when `!requires_trap_deferral` and either no trapping member uses `PropagateExact` or at most 1 member can trap, attributes fused-MIR traps to the sole trapping member's `NodeId`, validates all `stage.external_inputs` lengths before indexing, preserves exact `ReductionTree` (`SequentialLeft` / `Pairwise { radix }`), stable compaction positions, and deferred `(stage_rank, element)` first-observable failure semantics. |
| `crates/slime-llvm/src/facts/proved.rs`, `ops/term.rs` | Extends `compute_defer_canon_nan` to pure scalar `f32`/`f64` return functions whose every `Terminator::Return` flows exclusively from canonicalizing float arithmetic ops (`FAdd`/`FSub`/`FMul`/`FDiv`/`FRem`), tracking `Terminator::Call { dst: Some(place), .. }` and partial projected writes in `non_arith_defs` so `Call`-assigned locals never get return-site NaN canonicalization and preserve raw signaling-NaN bits (`0x7f800001`). |
| `crates/slime-llvm/tests/g07_canon_nan_call_dst.rs` | End-to-end LLVM IR + `clang -O2` execution regression proving `Terminator::Call { dst }` preserves raw sNaN bits (`0x7f800001`), the arithmetic branch still emits canonical qNaN (`0x7fc00000`), and `pure_arith` emits exactly 1 deferred canonicalization check (`2139095040`). |
| `crates/slime-gpu/tests/g07_resident_render.rs` | 60-frame `GpuExecutionSession` `score -> select -> render` loop, missing-`VERTEX` / `E_GPU_IN_FLIGHT` / unsupported-driver negative controls, and R2 regression proving pure `BufferUsage::VERTEX` buffers render cleanly (while rejected by compute `dispatch`) and failed `encode_render_pass` cancels leaving `active_encoders == 0`. |
| `crates/slime-lower/tests/g07_fusion_and_memory.rs` | MIR synthesis with branching & spans, first-observable-failure parity, non-associative `f32` reduction trees, 40 random shapes/limits, rejection reasons, `E_GRAPH_CAPACITY`, overlap queues + non-aliasing scratch, 50-frame `ResidentLoopSession` parity vs unfused, and R2 regressions (`Map -> Scatter` deferral on `KeepLast`/`Wrapping`, single-trapping-member fused MIR `NodeId(0)` attribution, extra shorter auxiliary `node.inputs` edge refusal without panic, and `PrefixScan` empty-`outputs` integer input check). |
| `crates/slime-lower/examples/g07_native_bench.rs` | Compiles real Slime source kernels for **image**, **fluid**, **particle**, and **search** (`N = 1,048,576`, 30 paired trials, `slime_llvm::emit_module(OptLevel::O3)` + `clang -O3 -flto`) comparing unfused vs G07-fused vs canonical-NaN-matched hand-fused C vs plain un-canonicalized hand-fused C with raw `uint32_t` bit-for-bit verification. |

## Real defects caught & fixed (implementation + R1 review `#1689`)

1. **Multi-graph fused symbol collision (`fuse_mir.rs`):** Initial synthesis named stage 0 `__slime_fused_stage_0`, colliding across benchmark modules. Fixed by prefixing the sanitized graph name (`__slime_fused_<graph>_<stage>`).
2. **Per-op NaN canonicalization overhead (`slime-llvm`):** First native benchmark run measured `1.22x..2.85x` vs plain C because `compute_defer_canon_nan` bailed out on all float returns. Extending `compute_defer_canon_nan` with `all_returns_are_arith_canonical` + canonicalizing once at `Terminator::Return` eliminated 2–5 redundant canonicalizations per kernel while preserving raw signaling-NaN bits on non-arithmetic returns.
3. **Topological member sorting & `Filter -> Map` root preservation (`plan.rs`):** Re-sorted merged `members`/`producers`/`post_maps` by `topo_pos` and retained `Filter`'s `root_node` when fusing post-filter `Map` stages.
4. **Mutable parameter isolation in fused MIR (`fuse_mir.rs`):** Copied every stage argument into a fresh mutable local before entering the inlined callee.
5. **R1 P0 — `Terminator::Call { dst }` sNaN soundness (`proved.rs`):** `all_returns_are_arith_canonical` previously ignored `Terminator::Call { dst: Some(place), .. }` and projected `Statement::Assign` targets. Added `non_arith_defs` so any `Call`-written or partially-assigned local feeding `Return` disables deferred return canonicalization (verified end-to-end by `g07_canon_nan_call_dst`).
6. **R1 P1 — `GraphOp::Scatter` trap deferral (`plan.rs`):** `node_may_trap` previously returned `false` for `KeepFirst`/`KeepLast`/`Sum`/`Min`/`Max` with `Wrapping` and no `OutOfBounds` in `allowed_traps`, even though `apply_scatter_elem` traps unconditionally on out-of-bounds indices. Changed to `GraphOp::Scatter { .. } => true` (and also checked input integer `elem_ty` on `PrefixScan`/`Reduce`).
7. **R1 P1 — Fused MIR trap `NodeId` attribution (`compute_graph_plan.rs`):** Passing `members.last().node` misattributed traps when `Map0` could trap and `Map1` could not. Fixed to attribute to the sole trapping member's `NodeId` and fall back when `exact_trap_members > 0 && trap_members > 1` (while keeping `TrapMode::Abort` stages on the fused MIR fast path).
8. **R1 P1 — Unvalidated auxiliary `external_inputs`, `build_shards` overflow, pure `VERTEX` rendering & encoder leak (`fuse_mir.rs`, `compute_graph_plan.rs`, `plan_memory.rs`, `submit.rs`, `backend.rs`):** Refused fused MIR synthesis when `external_inputs` includes unreferenced non-op `node.inputs` edges and validated all `stage.external_inputs` lengths before indexing; switched `build_shards` to `saturating_mul`; added `GpuResourceTracker::encode_render_pass` for pure `BufferUsage::VERTEX` buffers while keeping `encode_dispatch` strict; cancelled encoders on `encode_dispatch`/`encode_render_pass` errors; excluded `sb_dsts` and `direct_render_bufs` from `compute_unfused_transient_bytes` and `compute_reused_only_peak`.

## Raised-bar native benchmark (E2B Linux x86-64, `N = 1,048,576` `f32`, 30 paired trials)

All outputs verified bit-for-bit against unfused, canonical-NaN-matched C, and plain un-canonicalized C across all `1,048,576` elements (`check_eq` via `memcpy` `uint32_t` comparison). Raw times below come from the latest R2 E2B run (`task-580`, higher absolute ms than earlier quiet-host `task-214` `0.4550..0.5222 ms` due to shared E2B load, while `fused / hand` ratios stayed steady).

| Pipeline | Unfused (ms) | G07 Fused (ms) | G07 p95 (ms) | Hand Canon (ms) | Hand Plain (ms) | `fused / hand` | `fused / plain` | `fused / unfused` | Unfused Scratch | Reused-Only Scratch | G07 Fused Scratch | Hand Scratch |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `image` | `2.6279` | **`1.1954`** | `1.5102` | `1.1744` | `1.0222` | **`1.0178x`** | `1.1694x` | `0.4549x` | `8,388,608 B` | `8,388,608 B` | **`0 B`** | `0 B` |
| `fluid` | `2.5488` | **`0.9952`** | `1.2330` | `0.9830` | `0.9544` | **`1.0125x`** | `1.0427x` | `0.3905x` | `8,388,608 B` | `8,388,608 B` | **`0 B`** | `0 B` |
| `particle` | `2.5244` | **`1.0604`** | `1.4847` | `0.9987` | `0.9311` | **`1.0618x`** | `1.1389x` | `0.4201x` | `8,388,608 B` | `8,388,608 B` | **`0 B`** | `0 B` |
| `search` | `2.8338` | **`1.2137`** | `1.6530` | `1.1906` | `1.0237` | **`1.0194x`** | `1.1856x` | `0.4283x` | `8,388,608 B` | `8,388,608 B` | **`0 B`** | `0 B` |

*(In a 3-stage elementwise pipeline, both transient intermediates `t1` and `t2` overlap during stage 1, so liveness reuse alone remains `8 MiB`; fusion eliminates both completely to `0 B`. Against canonical-NaN-matched hand-fused C — matching Slime's strict IEEE-754 canonical-NaN contract — all four sit at **`1.0125x..1.0618x`**, inside `<= 1.10x`. Against plain C with no NaN canonicalization at all, the single trailing canonicalization check adds **`+4.3%..+18.6%`** on this scalar/elementwise x86-64 harness.)*

Prior quiet-host R1 run (`task-214`, canonical-NaN-matched C only): `image 0.5222 / 0.5050 ms (1.0342x)`, `fluid 0.4567 / 0.4528 ms (1.0085x)`, `particle 0.4550 / 0.4597 ms (0.9897x)`, `search 0.4965 / 0.4956 ms (1.0018x)`. Before the `slime-llvm` `compute_defer_canon_nan` fix, ratios vs un-canonicalized C were `image 2.7562x`, `fluid 1.2976x`, `particle 1.7866x`, `search 2.2230x`.

## Resident `score -> select -> render` transfer & allocation proof

- **`GpuExecutionSession` (`g07_resident_render.rs`, 60 frames, `n_points = 1,024`, recording `GpuBackendDriver`):**
  - One-time initial upload: `16,384 B`, `5` allocations.
  - Frames `0..60`: `bytes_readback = 0`, `bytes_device_copied = 0`, `total_allocations = 5` (`0` per-frame allocs), `total_frees = 0`, constant `live_bytes`, per-frame upload `16 B` (tiny query uniform only), `dispatches = 120`, `renders = 60`.
  - Pure `BufferUsage::VERTEX` buffer renders directly via `encode_render_pass` and is still rejected by compute `dispatch`; missing-`VERTEX` / `E_GPU_IN_FLIGHT` / unsupported-driver controls fail cleanly with zero leaked encoders (`active_encoders == 0`).
- **`ResidentLoopSession` (`g07_fusion_and_memory.rs`, 50 frames, `n = 64`):**
  - `direct_render_bindings = 1` (`host_copy = false`, `implicit_readback = false`, `ResidentBufferRole::DirectRenderVertex`).
  - `implicit_full_readback_bytes = 0`, `host_copy_bytes = 0`, `loop_allocations = 0`, constant `frame_live_bytes`, pixel output matches unfused `execute_compute_graph` verbatim.

## Commands run (R2 E2B `slime-linux-x64-v2`, `rustc 1.101.0`, `clang 23.1.8`)

```sh
cargo clippy --locked -p slime-mir -p slime-gpu -p slime-vm -p slime-lower -p slime-llvm --no-deps --all-targets -- -D warnings
cargo test --locked -p slime-mir --lib
cargo test --locked -p slime-gpu --test g07_resident_render --test g05_buffer_ownership --test g06_contracts_and_features
cargo test --locked -p slime-vm --lib
cargo test --locked -p slime-lower --test g07_fusion_and_memory --test g01_compute_graph --test g01_round2_regressions --test g02_review_graph_layout_adversarial
cargo test --locked -p slime-llvm --test g07_canon_nan_call_dst --test codegen_opt --test v02_proved_facts --test v02_review_adversarial --test t18_asin_acos_parity --test g03_native_cpu_suite --test v03_simd_matrix
cargo run --locked -p slime-lower --example g07_native_bench -- /tmp/g07-bench
```

## Test results (R2 `task-580`, `E2B_EXIT=0`, `E2B_KILLED=iy9yzlajnvjfa5y1cyfdx`)

- `cargo clippy --locked -p slime-mir -p slime-gpu -p slime-vm -p slime-lower -p slime-llvm --no-deps --all-targets -- -D warnings`: **0 warnings, 0 errors** (`42.04s`)
- `slime-mir --lib`: **24/24 PASS** (`0.26s`, includes `build_shards_saturates_near_u64_max`)
- `slime-gpu`: `g05_buffer_ownership` **7/7 PASS** (`0.11s`), `g06_contracts_and_features` **7/7 PASS** (`0.02s`), `g07_resident_render` **3/3 PASS** (`0.00s`)
- `slime-vm --lib`: **7/7 PASS** (`0.00s`)
- `slime-lower`: `g01_compute_graph` **2/2 PASS** (`0.01s`), `g01_round2_regressions` **4/4 PASS** (`0.36s`), `g02_review_graph_layout_adversarial` **2/2 PASS** (`0.00s`), `g07_fusion_and_memory` **6/6 PASS** (`0.06s`)
- `slime-llvm`: `codegen_opt` **12/12 PASS** (`1.84s`), `g03_native_cpu_suite` **5/5 PASS** (`2.30s`), `g07_canon_nan_call_dst` **1/1 PASS** (`0.14s`), `t18_asin_acos_parity` **2/2 PASS** (`10.85s`), `v02_proved_facts` **3/3 PASS** (`0.19s`), `v02_review_adversarial` **5/5 PASS** (`0.17s`), `v03_simd_matrix` **8/8 PASS** (`49.59s`)
- Prior R1 check on `h09_split_guard` (unchanged files): **2/3 PASS** — `no_owned_crate_file_exceeds_1500_lines` failed solely on 8 pre-existing untouched files (`crates/slime-lower/src/calls/method.rs`, `t10.rs`, `crates/slime-mir/src/autodiff/reverse.rs`, `opt_verify/{bisim,sym}.rs`, `passes/proved_opt/bounds_hoist.rs`, `passes/shake.rs`, `semantics.rs`); zero G07 files exceed 1,500 lines.

## Applicable scorecard rows

| Row | Status in G07 |
| --- | --- |
| `A01` | Exact output & first-observable-failure parity across fused/unfused, random shapes, reduction trees, `Call`-dst sNaN preservation, and `slime-llvm` regressions; zero silent fallbacks. |
| `A03` | Static purity-first rejection (`E_GRAPH_EFFECT`), explicit `FusionRejectReason` diagnostics, and `E_GRAPH_CAPACITY` refusal on impossible working sets. |
| `A10`, `A12` | Resident `score -> select -> render` loop with zero implicit full readbacks, zero intervening host copies, zero per-frame allocations, and constant `live_bytes` (validated via `ResidentLoopSession` + recording `GpuBackendDriver`). Physical GPU frame timing unrun in E2B CPU-only sandbox. |
| `A11` | `ExecutionLimits` / `PlanOptions` preserve explicit device selection, tiling, and multi-device shard boundaries without altering numeric or trap contracts. |
| `A13`, `A14`, `A15`, `A19` | Direct compute-to-render handoff (pure `BufferUsage::VERTEX` via `encode_render_pass`), zero-allocation steady-state loops, `0 B` fused scratch peak vs `8 MiB` unfused, and `1.0125x..1.0618x` native parity vs canonical-NaN-matched hand-fused C (`1.0427x..1.1856x` vs plain un-canonicalized C). |

## Honest disclosures & limitations

1. **"Ordinary function calls build a graph" (`G07.md` Raised Bar) is not yet implemented:** G07 plans, fuses, tiles, colors, and executes explicit `ComputeGraph` IR; automatic graph capture from ordinary Slime function calls remains future work.
2. **Physical GPU & multi-GPU hardware execution unrun in E2B Linux x86-64 (CPU-only):** `GpuExecutionSession::render_from_buffer` and multi-device `DeviceShard` planning were verified via a recording `GpuBackendDriver` and `ResidentLoopSession`, not against physical Metal, Vulkan, D3D12, or multi-GPU hardware (note G06 separately verified physical Apple M5 Max Metal, Chrome/WebKit WebGPU, and Lavapipe Vulkan).
3. **`g07_native_bench` scope:** Benchmarks 3-stage elementwise pure `Map`/`Zip` kernels (`image`, `fluid`, `particle`, `search`, `N = 1,048,576`) compiled to LLVM IR and invoked via a C loop harness (`clang -O3 -flto`), **not** full Slime-emitted multi-stage loops (and not `Filter`/`Reduce`/`PrefixScan`/`Scatter` or `slime-rt-gpu` `RENDER_QUAD` shader emission). Post-fix ratios vs un-canonicalized plain C (`1.0427x..1.1856x`) are reported alongside canonical-NaN-matched C (`1.0125x..1.0618x`).
4. **Telemetry fields that are currently write-never `0` and static `frame_live_bytes`:** `GpuTransferStats::bytes_device_copied` and `TransferMetrics::{host_copy_bytes, implicit_full_readback_bytes}` are currently initialized to `0` and never incremented because `render_from_buffer` and `execute_planned_graph` contain no device-copy, host-copy, or implicit-readback paths. `ResidentLoopSession::frame_live_bytes` records the static planned peak (`resident_peak_bytes + scratch_peak_bytes`), not live Rust host `Vec<Value>` heap capacity (and the VM simulator clones `Vec<Value>` buffers on the Rust host when stepping, while logical device-buffer `loop_allocations` stay `0` on frames `1..50`).
5. **`synthesize_fused_mir` scope:** Synthesizes verified MIR functions for multi-block pure `Map`/`Zip` chains without `Call`/borrows/drops/collections/extra non-op `node.inputs` when `!requires_trap_deferral`. Chains requiring trap deferral or containing `Filter`/`Reduce`/`PrefixScan`/`Scatter` run through `execute_planned_graph`'s fused stage executor with exact `(stage_rank, element)` deferral and zero intermediate buffer materialization.
6. **Unrelated pre-existing `h09_split_guard` failure:** 8 untouched files in `slime-lower`/`slime-mir` exceed 1,500 lines (listed above); every G07 file is strictly `<= 1,370` lines.
7. **Cross-OS CI & `ci_perf_guard.py`:** Pending PR CI runs; no `tools/ci_perf_baseline.json` edits or `SLIME_PERF_OVERRIDE` used.

## Wave 2B addendum — Expanded `synthesize_fused_mir` & explicit pipeline options

- **Branch:** `v0.1.0/feat/w2b-s03-g07-f03` (branched from `893c32c7f33f57e50f53d84cf7932a831a510842`)
- **Host / Toolchain:** macOS ARM64, `rustc` / `clippy` (LLVM 23, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_INCREMENTAL=0`, `CARGO_BUILD_JOBS=2`)
- **Files changed (all `<= 1,132` lines):**
  - `crates/slime-mir/src/graph/fuse_mir.rs` (`1,132` lines): extended `synthesize_fused_mir` beyond `StageKind::Elementwise` to synthesize verified MIR functions (`verify_module`) for:
    - **`StageKind::Filter`** (`(external_inputs...) -> (keep: bool, value: T)`): short-circuits `post_maps` on `keep == false`, returning `(false, zero)`.
    - **`StageKind::Reduce` / `StageKind::PrefixScan`** (`(acc, external_inputs...) -> T`): supports `Add`/`Mul` (respecting `OverflowPolicy::CheckedTrap`/`Wrapping`/`Saturating` and `FAdd`/`FMul`), `BitAnd`/`BitOr`/`BitXor`, and `Min`/`Max`.
    - **`StageKind::Scatter`** (`(external_inputs...) -> (val: V, idx: I)`): fuses non-trapping producers and refuses any `producers.iter().any(|m| m.may_trap)` to prevent trap reordering.
    - **Global alias-conflict guard:** skips synthesis when any `stage.outputs` handle also appears in `stage.external_inputs`.
    - Shared `graph_tag`, `collect_member_inputs`, `validate_member_callbacks`, `inline_cb_call`, and `inline_member_chain` helpers.
  - `crates/slime-lower/src/compute_graph.rs` (`1,122` lines): added `.scatter(...)` method lowering (`emit_scatter_node`) and literal option parsing for `scan`/`reduce` (`"add"`, `"mul"`, `"min"`, `"max"`, `"and"`/`"bit_and"`, `"or"`/`"bit_or"`, `"xor"`/`"bit_xor"`, `exclusive: bool`) and `scatter` (`"keep_first"`, `"keep_last"`, `"sum"`, `"min"`, `"max"`, `"trap"`/`"error_on_duplicate"` -> `ScatterConflict::ErrorOnDuplicate`).
  - `crates/slime-lower/tests/g07_w2b_fusion.rs` (`359` lines): end-to-end tests executing fused `Filter` (verifying `100 / x` is skipped when `keep == false` and returns `20` when `keep == true`), `Reduce(Max)` (`18`), and `PrefixScan(Add)` (`[2, 6, 12, 20]`) directly in `slime_vm`, asserting trapping `Scatter` producer refusal (`bplan.stages.len() == 1`, `b_created.is_empty()`), and verifying `lower_explicit_pipeline` parses `scan(xs, "mul", true)` and `reduce(s, "max")`.

### Commands run

```sh
cargo test --locked --offline -p slime-lower --test g07_w2b_fusion --test g07_fusion_and_memory --test g07_review_adversarial --test g07_review_birch_adversarial
cargo test --locked --offline -p slime-mir --lib
cargo clippy --locked --offline --no-deps -p slime-mir -p slime-lower --lib --test g07_w2b_fusion -- -D warnings
```

### Results

- `slime-lower`: `g07_fusion_and_memory` **6/6 PASS** (`0.03s`), `g07_review_adversarial` **6/6 PASS** (`0.02s`), `g07_review_birch_adversarial` **4/4 PASS** (`0.03s`), `g07_w2b_fusion` **3/3 PASS** (`0.01s`)
- `slime-mir --lib`: **31/31 PASS** (`0.09s`)
- `cargo clippy --locked --offline --no-deps -p slime-mir -p slime-lower --lib --test g07_w2b_fusion -- -D warnings`: **0 warnings, 0 errors**

### Honest Wave 2B scope disclosure

- `crates/slime-vm/src/compute_graph_plan.rs` was outside Wave 2B exclusive ownership and remained untouched; it continues to dispatch `stage.fused_mir_fn` inside `StageKind::Elementwise`, while `Filter`/`Reduce`/`PrefixScan`/`Scatter` synthesized MIR functions are verified directly in `slime_vm` via `g07_w2b_fusion.rs`. Wiring `execute_planned_graph` to call `fused_mir_fn` for `Filter`/`Reduce`/`PrefixScan`/`Scatter` stages is a clean follow-up.
- Added `#[allow(clippy::too_many_arguments)]` on `inline_cb_call` in `fuse_mir.rs` matching existing style in `plan.rs` and `compute_graph.rs`.

### Round 2 review fixes

- **`crates/slime-lower/src/compute_graph.rs`:** replaced all 8 `.and_then(parse_*).unwrap_or(...)` sites on optional `scan`/`reduce`/`scatter` arguments (both method and free-call forms) with strict `match` returning `None` (`?`) when an argument is present and invalid, eliminating silent fallback to `Add` / `exclusive = false` / `0` / `KeepLast`.
- **`crates/slime-mir/src/graph/fuse_mir.rs`:** strengthened the alias-conflict guard from `BufferHandle` equality to `BufferId` equality (`o.id == i.id`) across differing versions.
- **`crates/slime-lower/tests/g07_w2b_fusion.rs`:** added `invalid_pipeline_option_literals_fail_closed` verifying `scan(xs, "bogus_op")`, `scan(xs, "add", "not_a_bool")`, `reduce(xs, "bogus_op")`, and `scatter(xs, idx, 10, "trap_typo")` emit no node/output, and verifying differing-version `BufferId` aliases refuse `synthesize_fused_mir`.
- Re-verified: `g07_w2b_fusion` **4/4 PASS** (`0.01s`), `g07_fusion_and_memory` **6/6**, `g07_review_adversarial` **6/6**, `g07_review_birch_adversarial` **4/4**, and `cargo clippy --locked --offline --no-deps -p slime-mir -p slime-lower --lib --test g07_w2b_fusion -- -D warnings` **0 warnings, 0 errors**.

## Wave 3A Addendum — `slime-vm` End-to-End Fused Non-Elementwise `ComputeGraph` Execution

- **Files changed:**
  - `crates/slime-vm/src/compute_graph_plan.rs`: extracted shared `pick_fused_mir`, `validate_fused_ext`, `run_fused_tiles`, `is_float_minmax`, and `store_stage_out` helpers and wired Wave 2B's synthesized `stage.fused_mir_fn` kernels directly into `execute_planned_graph` across **`StageKind::Filter`**, **`StageKind::Reduce`**, **`StageKind::PrefixScan`**, and **`StageKind::Scatter`** (in addition to `Elementwise`).
  - **Semantic guards preserved:**
    - `Filter`: requires all `post_maps` to be `GraphOp::Map` (so `Zip` against an external buffer never mismatches unfused `out_idx` indexing); short-circuits `post_maps` on `keep == false`.
    - `Reduce`: restricts `fused_mir_fn` to `ReductionTree::SequentialLeft` so `Pairwise { radix }` preserves exact floating-point tree rounding; falls back on float `Min`/`Max` because `fuse_mir`'s `<`/`>` differs from Rust `f32::min`/`f64::min` on `NaN`.
    - `PrefixScan`: supports both inclusive and exclusive modes (including empty inputs) and falls back on float `Min`/`Max` for `NaN` parity.
    - `Scatter`: requires zero trapping producers (`producers.iter().all(|m| !m.may_trap)`) and routes OOB/duplicate conflicts through `apply_scatter_elem` attributed to `scatter_node`.
    - All stages validate every `stage.external_inputs` buffer length equals `n` before indexing and keep exact trap deferral when `stage.requires_trap_deferral` or `exact > 0 && traps > 1`.
  - `crates/slime-vm/tests/g07_w3a_fused_vm.rs`: end-to-end tests covering fused `Filter` short-circuit (`fused_mir_invocations == 4`), fused `Reduce(Max)` (`SequentialLeft`), `Pairwise { radix: 2 }` preservation (`fused_mir_invocations == 0`), float `Min` `NaN` fallback parity (`fused_mir_invocations == 0`), inclusive/exclusive/empty `PrefixScan(Add)`, fused `Scatter` (`Sum` + `OutOfBounds` attribution + trapping-producer refusal), and exact parity vs unfused `execute_compute_graph`.
- **Exact commands & results:**
```sh
cargo test --locked --offline -p slime-vm --lib --test g07_w3a_fused_vm
cargo clippy --locked --offline --no-deps -p slime-vm --lib --tests -- -D warnings
cargo test --locked --offline -p slime-lower --test g07_fusion_and_memory --test g07_review_adversarial --test g07_review_birch_adversarial --test g07_review_spruce_w2b_adversarial --test g07_w2b_fusion
```
  - `slime-vm --lib`: **8/8 PASS** (`0.00s`), `g07_w3a_fused_vm`: **3/3 PASS** (`0.00s`)
  - `cargo clippy --locked --offline --no-deps -p slime-vm --lib --tests -- -D warnings`: **0 warnings, 0 errors** (`2.08s`)
  - `slime-lower`: `g07_fusion_and_memory` **6/6**, `g07_review_adversarial` **6/6**, `g07_review_birch_adversarial` **4/4**, `g07_review_spruce_w2b_adversarial` **1/1**, `g07_w2b_fusion` **4/4** (**21/21 PASS**)

## Wave 4E Addendum — Live Apple M5 Max Metal 4 Execution of All 5 `ComputeGraph` Stage Patterns

- **Added:** `crates/slime-gpu/tests/g07_live_metal_compute_graph.rs` — builds `slime_gpu_metal` into `CARGO_TARGET_DIR/slime-rt-gpu/slime_gpu_metal` and dispatches all 5 fused `ComputeGraph` stage patterns live on Apple M5 Max Metal 4 via `NativeGpuDriver` + `GpuExecutionSession`, asserting bit-exact `u32` parity against CPU reference math (and non-empty HLSL emission):
  1. `Elementwise`: chained `((a * 2) + b) * 3`
  2. `Filter`: predicate `a != 0` + short-circuit `post_map` `100 / a`
  3. `Reduce`: atomic `Add` + `Max`
  4. `PrefixScan`: inclusive and exclusive scans over 64 elements
  5. `Scatter`: duplicate `Sum` into 8 bins via `atomicAdd`
- **Verified (macOS `arm64`, Apple M5 Max Metal 4, LLVM 23):**
  - `cargo test --locked --offline -p slime-gpu --test g07_live_metal_compute_graph`: **1/1 PASS** (`0.07s` cached RT; `6.97s` cold RT build)
  - `cargo test --locked --offline -p slime-gpu --test g07_resident_render`: **3/3 PASS** (`0.00s`)
  - `cargo clippy --locked --offline --no-deps -p slime-gpu --all-targets -- -D warnings`: **0 warnings, 0 errors**
  - `python3 -B runtime/contracts/check_contracts.py`: `contracts OK: 710 exported functions across 11 services; slime-rt-c 4151 / 8000 lines`
- **Still open:** direct `slime-mir` -> `slime-gpu` runtime dispatch from ordinary Slime source calls and non-Apple physical GPU execution remain outside `crates/slime-gpu`.
