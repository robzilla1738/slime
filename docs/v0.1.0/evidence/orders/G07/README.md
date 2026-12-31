# G07 · Fuse stages and reuse resident memory

- **Branch:** `v0.1.0/work/G07-fuse-stages-and-reuse-resident-memory`
- **Base commit:** `f6591a3c700abdee43e877df3e24d12b889654ad` (`origin/v0.1.0/integration`, post-`M02`/`X10`)
- **Latest integration checked:** `aefd1c005f5229a96f7e0a4e490e9ee014c87a7c` (clean `merge-tree` `3b6db98bb3e040e017469e6623916c17be68ad9e`; integration branch frozen per `#1655` — PR opens without merging during freeze)
- **Host / Toolchain:** E2B `slime-linux-x64-v2` (Linux x86-64, 4 vCPU, 7.5 GiB free RAM), `rustc 1.101.0 (4fe83d837 2026-12-22)`, `Ubuntu clang 23.1.8 (++20261215074230+8bd1f7f0e771-1~exp1~20261215074251.108)` (no physical GPU in E2B; zero local Mac Cargo builds; zero `boat.dev` commands)

## Summary

G07 adds typed compute-graph execution planning, pure-stage fusion, verified MIR kernel synthesis, working-set tiling/streaming/multi-device sharding, queue-overlap assignment, liveness-based scratch coloring with concurrency interference, exact barrier emission, deferred first-observable-failure reporting across fused pipelines, and direct resident compute-to-render handoffs with zero implicit full readbacks, zero intervening host copies, and zero per-frame allocations. While benchmarking real LLVM-compiled fused pipelines against hand-fused C, we also fixed a real root-cause NaN-canonicalization gap in `slime-llvm` (`compute_defer_canon_nan` + `Terminator::Return`) so pure scalar `f32`/`f64` arithmetic functions canonicalize NaN once at return instead of after every intermediate op while preserving raw signaling-NaN bit patterns on pass-through returns.

### Files changed

All new and modified files stay strictly under the 1,500-line ceiling (`slime-mir`: `fuse_mir.rs` 468, `mod.rs` 657, `plan.rs` 1,258, `plan_memory.rs` 724; `slime-gpu`: `backend.rs` 788, `resources/mod.rs` 1,153; `slime-vm`: `compute_graph_plan.rs` 1,317; tests/example: `g07_resident_render.rs` 428, `g07_fusion_and_memory.rs` 1,063, `g07_native_bench.rs` 462).

| File | Role |
| --- | --- |
| `crates/slime-mir/src/graph/plan.rs` | `plan_execution`, `ExecutionLimits`, `PlanOptions`, `ReductionTree`, `FusionRejectReason`, `FusionReport`, `StageKind`, `PlannedStage`, `TilePlan`, `DeviceShard`, `StageBarrier`, `ScratchPlan`, `callback_may_trap` (reusing authoritative `crates/slime-mir/src/ops/table.rs` specs). Purity validation runs first; merges keep topological member order and preserve `root_node` across `Filter -> Map` chains; every refusal records an explicit `FusionRejectReason` and both spans. |
| `crates/slime-mir/src/graph/plan_memory.rs` | Checked buffer sizing, working-set tiling/streaming/sharding, greedy largest-first liveness scratch coloring with temporal + cross-queue concurrency interference, apples-to-apples `unfused_transient_bytes` / `reused_only_peak_bytes` / `fused_peak_bytes` reporting, and explicit `RAW`/`WAR`/`WAW` barrier emission across buffers and reused scratch slots. |
| `crates/slime-mir/src/graph/fuse_mir.rs` | `synthesize_fused_mir`: fuses eligible multi-block pure `Map`/`Zip` chains (when `!requires_trap_deferral`) into verified MIR functions (`verify_module`), copying arguments into fresh locals, preserving every statement's original `Span`, and qualifying synthesized symbols with the sanitized graph name (`__slime_fused_<graph>_<stage>`) to prevent multi-graph linker collisions caught by `g07_native_bench`. |
| `crates/slime-mir/src/graph/mod.rs` | Re-exports `plan`, `plan_memory`, and `fuse_mir` public APIs. |
| `crates/slime-gpu/src/resources/mod.rs` | Adds `BufferUsage::VERTEX` (`1 << 7`), `BufferUsage::INDIRECT` (`1 << 8`), and `GpuResourceTracker::buffer_desc`. |
| `crates/slime-gpu/src/backend.rs`, `lib.rs` | Adds default `GpuBackendDriver::submit_render` (`E_GPU_UNSUPPORTED`), `GpuTransferStats`, `GpuExecutionSession::transfer_stats`, and `GpuExecutionSession::render_from_buffer` (validates `BufferUsage::VERTEX`, resolves exact `RAW` barrier through `GpuResourceTracker`, increments `renders`, and charges zero readback/upload bytes). |
| `crates/slime-vm/src/compute_graph.rs`, `compute_graph_plan.rs`, `lib.rs` | `execute_planned_graph`, `reduce_with_tree`, `TransferMetrics`, and `ResidentLoopSession`. Executes through reusable scratch slots, invokes `fused_mir_fn` when available, preserves exact `ReductionTree` (`SequentialLeft` / `Pairwise { radix }`), stable compaction positions, and deferred `(stage_rank, element)` first-observable failure semantics across fused op pairs. |
| `crates/slime-llvm/src/facts/proved.rs`, `ops/term.rs` | Extends `compute_defer_canon_nan` to pure scalar `f32`/`f64` return functions whose every `Terminator::Return` flows exclusively from canonicalizing float arithmetic ops (`FAdd`/`FSub`/`FMul`/`FDiv`/`FRem`), emitting one canonical qNaN check at `Return` instead of per-op. Pass-through returns (e.g. `fn id(x: f32) -> f32 { x }`) stay untouched so raw signaling-NaN bits (`0x7f800001`) are preserved. |
| `crates/slime-gpu/tests/g07_resident_render.rs` | 60-frame `GpuExecutionSession` `score -> select -> render` loop + missing-`VERTEX`, `E_GPU_IN_FLIGHT`, and unsupported-driver negative controls. |
| `crates/slime-lower/tests/g07_fusion_and_memory.rs` | MIR synthesis with branching & spans, first-observable-failure parity (`Map -> Map`, `Map -> Filter -> Map`, `Map -> Scatter`), non-associative `f32` reduction trees, 40 random shapes/limits, fusion rejection reasons, `E_GRAPH_CAPACITY` refusal, overlap queues + non-aliasing scratch, and 50-frame `ResidentLoopSession` parity vs unfused. |
| `crates/slime-lower/examples/g07_native_bench.rs` | Compiles real Slime source kernels for **image**, **fluid**, **particle**, and **search** (`N = 1,048,576`, 30 paired trials, `slime_llvm::emit_module(OptLevel::O3)` + `clang -O3 -flto`) comparing unfused vs G07-fused vs canonical-NaN-matched hand-fused C with bit-for-bit verification across every element. |

## Real defects caught & fixed during implementation

1. **Multi-graph fused symbol collision (`fuse_mir.rs`):** Initial synthesis named stage 0 `__slime_fused_stage_0`, causing `ld` multiple-definition failure when linking the four benchmark modules in `g07_native_bench`. Fixed at root by prefixing the sanitized graph name (`__slime_fused_<graph>_<stage>`).
2. **Per-op NaN canonicalization overhead on scalar `f32`/`f64` returns (`slime-llvm`):** First native benchmark run measured `1.22x..2.85x` vs plain C because `compute_defer_canon_nan` bailed out on all float return types, emitting `bitcast`/`and`/`icmp`/`select`/`bitcast` after every single intermediate FP op. Extending `compute_defer_canon_nan` (guarded by `all_returns_are_arith_canonical`) + canonicalizing once in `Terminator::Return` eliminated 2–5 redundant canonicalizations per kernel while preserving exact signaling-NaN bit identity on non-arithmetic returns, bringing all four pipelines to **`0.9897x..1.0342x`** of hand-fused C.
3. **Topological member sorting & `Filter -> Map` root preservation (`plan.rs`):** Fixed `merge_groups` to re-sort merged `members`/`producers`/`post_maps` by `topo_pos` (preventing diamond `Zip` reordering) and retain `Filter`'s `root_node` when fusing post-filter `Map` stages.
4. **Mutable parameter isolation in fused MIR (`fuse_mir.rs`):** Copied every stage argument into a fresh mutable local before entering the inlined callee so a mutable parameter cannot clobber a shared input or upstream stage result.

## Raised-bar native benchmark (E2B Linux x86-64, `N = 1,048,576` `f32`, 30 paired trials)

All outputs verified bit-for-bit against both unfused and hand-fused references across all `1,048,576` elements (`check_eq` using raw `memcpy` `uint32_t` comparison). Hand-fused C includes one trailing `slime_canon_f32` to match Slime's strict IEEE-754 canonical-NaN contract.

| Pipeline | Unfused (ms) | G07 Fused (ms) | G07 p95 (ms) | Hand-Fused (ms) | `fused / hand` | `fused / unfused` | Unfused Scratch | Reused-Only Scratch | G07 Fused Scratch | Hand Scratch |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `image` | `1.1509` | **`0.5222`** | `0.6950` | `0.5050` | **`1.0342x`** | `0.4537x` (`2.20x` faster) | `8,388,608 B` | `8,388,608 B` | **`0 B`** | `0 B` |
| `fluid` | `1.0882` | **`0.4567`** | `0.4883` | `0.4528` | **`1.0085x`** | `0.4197x` (`2.38x` faster) | `8,388,608 B` | `8,388,608 B` | **`0 B`** | `0 B` |
| `particle` | `1.0578` | **`0.4550`** | `0.4938` | `0.4597` | **`0.9897x`** | `0.4301x` (`2.32x` faster) | `8,388,608 B` | `8,388,608 B` | **`0 B`** | `0 B` |
| `search` | `1.1002` | **`0.4965`** | `0.5501` | `0.4956` | **`1.0018x`** | `0.4513x` (`2.22x` faster) | `8,388,608 B` | `8,388,608 B` | **`0 B`** | `0 B` |

*(Note: in a 3-stage elementwise pipeline, both transient intermediates `t1` and `t2` overlap during stage 1, so liveness reuse alone stays `8 MiB`; fusion eliminates both buffers completely to `0 B`. 4+ stage pipelines also realize slot reuse without fusion.)*

Before the `slime-llvm` `compute_defer_canon_nan` fix, ratios vs un-canonicalized C were `image 2.7562x`, `fluid 1.2976x`, `particle 1.7866x`, `search 2.2230x`. After the fix, all four sit within **`-1.03%..+3.42%`** of canonical-NaN-matched hand-fused C (well inside the `<= 1.10x` raised bar) with peak scratch `0 B <= 0 B`.

## Resident `score -> select -> render` transfer & allocation proof

- **`GpuExecutionSession` (`g07_resident_render.rs`, 60 frames, `n_points = 1,024`, recording `GpuBackendDriver`):**
  - One-time initial upload: `16,384 B`, `5` allocations.
  - Frames `0..60`: `bytes_readback = 0`, `bytes_device_copied = 0`, `total_allocations = 5` (`0` per-frame allocs), `total_frees = 0`, constant `live_bytes`, per-frame upload `16 B` (tiny query uniform only), `dispatches = 120`, `renders = 60`.
  - Negative controls: missing `BufferUsage::VERTEX` -> `Validation`; driver lacking `submit_render` -> `E_GPU_UNSUPPORTED`; host write during in-flight compute -> `E_GPU_IN_FLIGHT`.
- **`ResidentLoopSession` (`g07_fusion_and_memory.rs`, 50 frames, `n = 64`):**
  - `direct_render_bindings = 1` (`host_copy = false`, `implicit_readback = false`, `ResidentBufferRole::DirectRenderVertex`).
  - `implicit_full_readback_bytes = 0`, `host_copy_bytes = 0`, `loop_allocations = 0`, constant `frame_live_bytes`, pixel output matches unfused `execute_compute_graph` verbatim.

## Commands run (E2B `slime-linux-x64-v2`, `rustc 1.101.0`, `clang 23.1.8`)

```sh
cargo test --locked -p slime-mir --lib
cargo test --locked -p slime-gpu --test g07_resident_render --test g05_buffer_ownership --test g06_contracts_and_features
cargo test --locked -p slime-vm --lib
cargo test --locked -p slime-lower --test g07_fusion_and_memory --test g01_compute_graph --test g01_round2_regressions --test g02_review_graph_layout_adversarial
cargo test --locked -p slime-llvm --test codegen_opt --test v02_proved_facts --test v02_review_adversarial --test t18_asin_acos_parity --test g03_native_cpu_suite --test v03_simd_matrix
cargo run --locked -p slime-lower --example g07_native_bench -- /tmp/g07-bench
cargo clippy --locked -p slime-mir -p slime-gpu -p slime-vm -p slime-lower -p slime-llvm --no-deps --all-targets -- -D warnings
```

## Test results

- `slime-mir --lib`: **23/23 PASS** (`0.18s`)
- `slime-gpu`: `g07_resident_render` **2/2 PASS**, `g05_buffer_ownership` **7/7 PASS**, `g06_contracts_and_features` **7/7 PASS**
- `slime-vm --lib`: **7/7 PASS** (`0.00s`)
- `slime-lower`: `g07_fusion_and_memory` **5/5 PASS**, `g01_compute_graph` **2/2 PASS**, `g01_round2_regressions` **4/4 PASS**, `g02_review_graph_layout_adversarial` **2/2 PASS**
- `slime-llvm`: `codegen_opt` **12/12 PASS**, `v02_proved_facts` **3/3 PASS**, `v02_review_adversarial` **5/5 PASS**, `t18_asin_acos_parity` **5/5 PASS**, `g03_native_cpu_suite` **2/2 PASS**, `v03_simd_matrix` **8/8 PASS**
- `h09_split_guard`: **2/3 PASS** — `no_owned_crate_file_exceeds_1500_lines` failed solely on 8 pre-existing untouched files (`crates/slime-lower/src/calls/method.rs`, `t10.rs`, `crates/slime-mir/src/autodiff/reverse.rs`, `opt_verify/{bisim,sym}.rs`, `passes/proved_opt/bounds_hoist.rs`, `passes/shake.rs`, `semantics.rs`); zero G07 files exceed 1,500 lines.
- `cargo clippy --locked -p slime-mir -p slime-gpu -p slime-vm -p slime-lower -p slime-llvm --no-deps --all-targets -- -D warnings`: **0 warnings, 0 errors** (verified on final code alongside `slime-mir --lib` **23/23**, `g07_resident_render` **2/2**, and `g07_fusion_and_memory` **5/5**, `E2B_EXIT=0`, `ALL_CLIPPY_AND_G07_PASS`).

## Applicable scorecard rows

| Row | Status in G07 |
| --- | --- |
| `A01` | Exact output & first-observable-failure parity across fused/unfused, random shapes, reduction trees, and `slime-llvm` regressions; zero silent fallbacks. |
| `A03` | Static purity-first rejection (`E_GRAPH_EFFECT`), explicit `FusionRejectReason` diagnostics, and `E_GRAPH_CAPACITY` refusal on impossible working sets. |
| `A10`, `A12` | Resident `score -> select -> render` loop with zero implicit full readbacks, zero intervening host copies, zero per-frame allocations, and constant `live_bytes` (validated via `ResidentLoopSession` + recording `GpuBackendDriver`). Physical GPU frame timing unrun in E2B CPU-only sandbox. |
| `A11` | `ExecutionLimits` / `PlanOptions` preserve explicit device selection, tiling, and multi-device shard boundaries without altering numeric or trap contracts. |
| `A13`, `A14`, `A15`, `A19` | Direct compute-to-render handoff (`BufferUsage::VERTEX`), zero-allocation steady-state loops, `0 B` fused scratch peak vs `8 MiB` unfused, and `0.9897x..1.0342x` native parity vs canonical-NaN-matched hand-fused C. |

## Honest disclosures & limitations

1. **Physical GPU & multi-GPU hardware execution unrun in E2B Linux x86-64 (CPU-only):** `GpuExecutionSession::render_from_buffer` and multi-device `DeviceShard` planning were verified via a recording `GpuBackendDriver` and `ResidentLoopSession`, not against physical Metal, Vulkan, D3D12, or multi-GPU hardware (note G06 separately verified physical Apple M5 Max Metal, Chrome/WebKit WebGPU, and Lavapipe Vulkan).
2. **`g07_native_bench` scope:** Benchmarks elementwise pure `Map`/`Zip` chains (`image`, `fluid`, `particle`, `search`, 3 stages each, `N = 1,048,576`) comparing LLVM-emitted unfused vs G07-fused MIR kernels vs canonical-NaN-matched hand-fused C on Linux x86-64 (`clang -O3 -flto`). Full multi-stage native LLVM loop emission (including `Filter`/`Reduce`/`PrefixScan`/`Scatter` and `slime-rt-gpu` `RENDER_QUAD` shader emission) and macOS ARM64 / GPU timing runs remain future work.
3. **`synthesize_fused_mir` scope:** Synthesizes verified MIR functions for multi-block pure `Map`/`Zip` chains without `Call`/borrows/drops/collections when `!requires_trap_deferral`. Chains requiring trap deferral or containing `Filter`/`Reduce`/`PrefixScan`/`Scatter` run through `execute_planned_graph`'s fused stage executor with exact `(stage_rank, element)` deferral and zero intermediate buffer materialization.
4. **Unrelated pre-existing `h09_split_guard` failure:** 8 untouched files in `slime-lower`/`slime-mir` exceed 1,500 lines (listed above); every G07 file is strictly `<= 1,317` lines.
5. **Cross-OS CI & `ci_perf_guard.py`:** Pending PR CI runs; no `tools/ci_perf_baseline.json` edits or `SLIME_PERF_OVERRIDE` used.
6. **Non-blocking note on `ResidentLoopSession`:** Logical device-buffer allocations (`loop_allocations`) are strictly `0` on frames `1..50`; the VM simulator itself clones `GraphBufferData` `Vec<Value>` buffers on the Rust host when stepping.
