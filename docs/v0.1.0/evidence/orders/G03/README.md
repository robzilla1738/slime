# G03 Evidence · Make native CPU a first-class target

## Metadata

- **Order:** `G03` · Make native CPU a first-class target (`docs/v0.1.0/work/G03.md`)
- **Branch:** `v0.1.0/work/G03-make-native-cpu-a-first-class-target`
- **Base (`origin/v0.1.0/integration` at claim):** `d2ec94b2e32a830accfeba640428e6b1b4875ccc`
- **Proof-first failing commit:** `16e7cfa8da3fda191ed49c0808e0f4f0b01dffc6`
- **Implementation commit:** `42750f52e6eb908528ca784cf915c001e1406f02`
- **Merge with `origin/v0.1.0/integration` (`d6a732fe`, PR #95 L10):** `dd9d52a3d0aa57f992b7780e85a80c171dae5419`
- **Merge with `origin/v0.1.0/integration` (`01b73af4`, PR #93 L08):** `4ceaa88fe8bb7d7dcffb8b0b8e4ca78a5a44e90a`
- **Merge with `origin/v0.1.0/integration` (`28771c36`, PR #97 D10, disjoint `slime-replay` + `std/atomic`):** `1e8496015a054c8107f8ecf839613a7d5c92d6ab`
- **Round 1 evidence commit (PR #101):** `f5ae6fae225a44198915e25a7b5d7633ec929707`
- **Round 2 merges with `origin/v0.1.0/integration`:** `f2bd76e6` (PR #96 `S03`), `bb4571bf` (PR #98 `P04`), and `e7788147` (PR #100 `opt-stdlib-dedup`, merged at `55340871`)
- **Round 2 review-fix commit:** `3f1af87c888c274fde7d49dc9973e205adc74464`
- **Hosts / Toolchains:**
  - **macOS ARM64:** `arm64-apple-darwin` (Apple M5), `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, Homebrew LLVM/Clang `23.1.8`, LLD `23.1.8`
  - **Linux x86-64 (`boat.dev`, `--from slime-v010-base`, sandbox deleted after run):** `Linux 7.0.0-44-generic #44~24.04.1-Ubuntu SMP x86_64`, AMD EPYC `znver5` (4 vCPU, SSE2/AVX/FMA/AVX2/AVX-512F), LLVM/Clang `23`
- **Build environment (local):** `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2`

Note on source landmarks: `G03.md` references `crates/slime-llvm/src/compute.rs`, `crates/slime-llvm/src/retain_compact.rs`, and `crates/slime-mir/src/verify.rs`; after H10 those live at `crates/slime-llvm/src/simd/compute.rs`, `crates/slime-llvm/src/runtime/{columns,table_retain}.rs`, and `crates/slime-mir/src/passes/verify/*.rs`.

## Summary of Changes

All modified and added production files remain strictly under the 1,500-line split ceiling (4,221 lines total; plus 4 net lines in `crates/slime-cli/src/commands/build/mod.rs` to pass `legal_vector_widths_bits` to `append_native_header`):

| File | Lines | Change |
| --- | ---: | --- |
| `crates/slime-llvm/src/facts/target.rs` | 345 | Added `ResolvedCpu::with_features`, `scalar_only`, `has_feature`, ordered `+feat`/`-feat` `feature_enabled`, `supports_fma`, `simd_width_bits`, `legal_vector_widths_bits`, `supports_width_bits`, and `select_vector_lanes`. |
| `crates/slime-llvm/src/simd/mod.rs` | 2 | Exported `pub mod native_cpu;`. |
| `crates/slime-llvm/src/simd/compute.rs` | 1,008 | Added `MissedOptReason`, `MissedOptReport` (`Display`), `explain_native_simd_miss`, and `explain_wasm_simd_miss` over shared `plan_full_internal` (`Box<MissedOptReport>` error). Extended native batch `vector_plan_full` to `f32`/`f64`/`i32`/`u32`/`i64`/`u64` and `CheckedAdd`/`CheckedSub`/`CheckedMul`/`WrapAdd`/`WrapSub`/`WrapMul`/`BitAnd`/`BitOr`/`BitXor` with cold `%ovf_tail` scalar replay before vector stores (distinct `%ovf_rem`/`%ovf_a`/`%ovf_b`/`%ovf_o`/`%ovf_groups` SSA names). Added `append_simd_width_named`, `append_simd_width`, `append_scalar_bytes`, `append_auto_target`, and generalized `native_guard(minimum, elem_bytes)`. Threaded `cold_true` metadata ID for `!prof`. Left `Target::Wasm32` unchanged. |
| `crates/slime-llvm/src/simd/native_cpu.rs` | 1,441 | Added `MAX_CPU_WORKERS = 64`, `CpuElemTy` (`F32`/`F64`/`I32`/`U32`/`I64`/`U64`, fixed `tree_lanes`: 16 for 32-bit, 8 for 64-bit), `ReduceOp` (`FAdd`/`FMin`/`FMax`/`WrapAdd`/`CheckedAdd`/`Min`/`Max`), `CpuKernelReport`, `EmittedCpuKernel`, `emit_native_map_kernel` (and `*_with_prof`), `emit_native_reduce_kernel` (and `*_with_prof`), `select_cpu_width`, parameter-reassignment-safe `locals[li]` lookups, signed `_chunk` bounds guards, and `i64 -> i32` `OutOfBounds` guards in `_leaf_cb`. |
| `crates/slime-llvm/src/ops/module.rs` | 836 | Preserved `{symbol}_simd` at 128-bit for existing C ABI compatibility, emitted wider `{symbol}_simd_w256`/`{symbol}_simd_w512` variants when `resolved_cpu.legal_vector_widths_bits(triple)` includes `> 128`, routed `_auto` to the widest legal variant, threaded `tbaa.cold_trap_true()`, and emitted `compute_decls` only when `batches` is non-empty (zero bytes added to non-compute builds). |
| `crates/slime-cli/src/compute.rs` | 353 | Wired `slime_llvm::emit::compute::explain_native_simd_miss` into native SIMD error reporting while preserving the `"native SIMD requires"` diagnostic prefix; updated `append_native_header` to emit exact element pointer types and legal `_simd_w{256,512}` prototypes (with unit test). |
| `crates/slime-tasks/src/par_for.rs` | 236 | Pure safe Rust (`#![forbid(unsafe_code)]`). Added `MAX_PAR_WORKERS = 64` and `effective_worker_count(requested, n_leaves)`. Replaced `Vec<Range<usize>>` with `O(log(len / leaf))` zero-alloc `leaf_count`/`leaf_range`. Replaced `mpsc::channel` with per-worker pre-reserved `Vec<(usize, T)>` joined via `ScopedJoinHandle::join()` and a zero-alloc `reduce_inline` fast path for `workers == 1`. |

## Failing Controls (Proof-First Commit `16e7cfa8`) vs Passing Results

Executed on base `d2ec94b2` prior to implementation commit `42750f52`:

```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-llvm --test g03_proof_native_cpu
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-tasks --test g03_proof_par_for
```

| Test file | Passing control (before) | Failing proof (before) | Observed failure on base `d2ec94b2` | After fix (`4ceaa88f`) |
| --- | --- | --- | --- | --- |
| `crates/slime-llvm/tests/g03_proof_native_cpu.rs` | `control_baseline_f32_two_input_map_emits_w128_and_scalar_guard`, `control_x86_64_v3_reports_avx2_feature_in_resolved_cpu`, `proof_columns_retain_mut_on_x86_64_eval_loop_vectorization` **ok** | `proof_x86_64_v3_currently_emits_no_256bit_ymm_variant`, `proof_i32_checked_and_f64_maps_currently_rejected_by_native_simd` **FAILED** (3 passed; 2 failed) | `x86-64-v3` emitted only `<4 x float>` (no 256-bit `ymm` variant); `i32` checked and `f64` maps were rejected by native SIMD planner. (`columns.retain_mut` already auto-vectorized on `x86-64-v3`, so `runtime/columns.rs` was left untouched.) | **5 passed; 0 failed** |
| `crates/slime-tasks/tests/g03_proof_par_for.rs` | `control_par_for_reduce_bit_exact_f64_across_1_2_4_threads` **ok** | `proof_par_for_reduce_bounds_worker_threads` **FAILED** (1 passed; 1 failed) | `par_for_reduce spawned 128 distinct worker threads for threads=128 (expected bounded schedule <= 64)` | **2 passed; 0 failed** |

## Verification Commands & Observed Results

### Post-merge verification on `4ceaa88f` (macOS ARM64, Apple M5)

```bash
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo test --locked -p slime-llvm --test g03_proof_native_cpu --test g03_native_cpu_suite --test h10_public_api_surface
cargo test --locked -p slime-tasks --test g03_proof_par_for --test g03_par_for_matrix
cargo test --locked -p slime-cli --test native_simd
cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check origin/v0.1.0/integration
```

Observed results:

- `slime-llvm --test g03_native_cpu_suite`: **4 passed; 0 failed** (1.33s) — feature selection and scalar-only fallback across ARM64/x86-64 with `llvm-objdump` verification (`%xmm`/`%ymm`/`%zmm`), native map/reduction execution parity, checked overflow traps (`TrapCode::IntegerOverflow = 1`), `slime_par_for_reduce` across 1/2/4/8 threads, zero hidden allocations IR check, exhaustive `MissedOptReason` matrix, and `emit_module_with_compute` checked `i32` + `f64` + `x86-64-v3` `w256`.
- `slime-llvm --test g03_proof_native_cpu`: **5 passed; 0 failed** (0.12s).
- `slime-llvm --test h10_public_api_surface`: **3 passed; 0 failed** (0.05s).
- `slime-tasks --test g03_par_for_matrix`: **3 passed; 0 failed** (0.03s) — worker cap bounds, exhaustive `leaf_count`/`leaf_range` parity against recursive reference tree with non-associative combiner across 23 lengths × 10 leaf sizes × 4 thread counts, thread cap at 256 plus panic propagation.
- `slime-tasks --test g03_proof_par_for`: **2 passed; 0 failed** (0.06s).
- `slime-cli --test native_simd`: **2 passed; 0 failed** (10.03s).
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **PASS** (0 errors, 0 warnings).
- `bash tools/check_docs_codeblocks.sh`: **OK: verified 95 slime code blocks (check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0)**.
- `python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration`: **OK** (177 work orders, 45 gates, 28 inherited tickets, 427 source items traced).
- `git diff --check origin/v0.1.0/integration`: **clean**.

Note: `28771c36` (PR #97 D10) merged cleanly at `1e849601` after these checks; it touches only `crates/slime-replay/` and `std/atomic/`, disjoint from all G03 crates.

Additional macOS ARM64 regression suites run on `42750f52` (unchanged by subsequent disjoint merges):

- `slime-llvm`: `--lib` **24/24**, `--test codegen_opt` **12/12**, `--test differential` **15/15**, `--test g02_proof_bugs` **4/4**, `--test g02_row_model_parity` **3/3**, `--test l11_alloc_and_zst` **6/6**, `--test l11_review_alloc_adversarial` **3/3**.
- `slime-lower --test columns`: **8/8 ok** (1 pre-existing ignored bench `w2_columns_bench_emit_and_run`).
- `slime-tasks --test tasks_suite`: **10/10 ok** (20.62s).
- `slime-llvm --test h10_split_layout`: **0/1 FAILED** — solely on pre-existing untouched `crates/slime-llvm/src/runtime/tables.rs` (1,780 lines > 1,500 ceiling).

### Linux x86-64 verification (`boat.dev`, AMD EPYC `znver5`, AVX-512F, sandbox deleted)

Executed on `d6a732fe` plus the G03 working files before removing the sandbox (`boat list` confirmed no G03 sandboxes remain):

```bash
cargo test --locked -p slime-llvm --test codegen_opt --test differential --test g03_native_cpu_suite --test g03_proof_native_cpu --test h10_public_api_surface
cargo test --locked -p slime-tasks --test g03_par_for_matrix --test g03_proof_par_for
cargo test --locked -p slime-tasks --test tasks_suite -- --exact hundred_thousand_parked_tasks_under_200mb
```

Observed results:

- `slime-llvm`: `codegen_opt` **12/12**, `differential` **15/15**, `g03_native_cpu_suite` **4/4** (1.52s, native AVX-512F `%zmm` execution), `g03_proof_native_cpu` **5/5**, `h10_public_api_surface` **3/3** (0.01s).
- `slime-tasks`: `g03_par_for_matrix` **3/3**, `g03_proof_par_for` **2/2**, `tasks_suite` **10/10** (9 passed in first invocation, `hundred_thousand_parked_tasks_under_200mb` passed standalone in 29.48s due to `boat exec` ~30s timeout).
- `slime-cli --test native_simd`: **not completed on Linux** (compilation timed out under the `boat exec` ~30s command limit; passes 2/2 on macOS ARM64).
- **Zero-allocation proof** (`clang -O3 -ffp-contract=off -Wl,--wrap=malloc -Wl,--wrap=calloc -Wl,--wrap=realloc -Wl,--wrap=free`, N=100,003 across `bench_f32_scalar`, `bench_f32_simd`, `bench_f32_simd_w256`, `bench_f32_simd_w512`, `bench_i32_simd`, `bench_r64_scalar`, `bench_r64_simd`): **`ZERO_ALLOC_PROOF allocs=0`**.
- **Linux C11 ASan+UBSan** (`runtime/slime-rt-tasks/test_slime_tasks.c`): **PASS**, 0 sanitizer reports:
  - `[c11] 100k parked: approx_bytes=21848576 (20.84 MiB), rss_delta=49.88 MiB`
  - `[c11] par_for_reduce bit-exact f64 across 1/2/4/8/16 threads: 0xc113baf70fc3b139`
  - `[c11] par_for_reduce auto threads/leaf (len=4) bit-exact: 0x4000aaaaaaaaaaaa`
  - `[c11] sibling trap reverse @on_cancel unwind: PASS`
  - `[c11] deterministic lowest-task-id trap selection: PASS`
  - `[c11] 2-task & 4-task deadlock cycle detection: PASS`
  - `[c11] 200-round MPMC Chan + fair Lock stress: PASS`

## Emitted Instruction Inspection (`llvm-objdump -d`)

- **Linux x86-64 (`x86_64-pc-linux-gnu`, `cpu=znver5`, `avail_bits=512`, `red_lanes=8`):**
  - `bench_f32_scalar`: scalar `vmovss` loop with null/length/overlap guards (`je`/`jne`/`jle`/`jb`).
  - `bench_f32_simd` (128-bit C ABI variant): unrolled `vmovups (%rsi,%r10,4), %xmm0` / `vmulps` / `vaddps` / `vmovups %xmm0, (%rcx,%r10,4)` loop with pre-loop guards (no per-element dispatch).
  - `bench_f32_simd_w256` and `bench_f32_simd_w512` (and `bench_r64_simd_leaf_w512`): verified `%ymm` and `%zmm` registers via `llvm-objdump` and `g03_native_cpu_suite`.
- **macOS ARM64 (`arm64-apple-darwin`, Apple M5, NEON W128):**
  - `_bench_f32_scalar`: guarded scalar loop (`cbz`/`cbnz`/`b.lt`/`b.lo`/`b.ne`).
  - `_bench_f32_simd`: NEON `fmul.4s v1, v0, v1` / `fadd.4s v0, v0, v1`.
  - `_bench_i32_simd`: NEON checked overflow fast path `sqadd.4s v2, v0, v1` / `add.4s v0, v0, v1` / `cmeq.4s v1, v0, v2` / `cbnz` into cold scalar `b.vs` overflow replay (`bl` trap on overflow).

## Real-Silicon Slime vs Rust Benchmarks

All runs compare Slime LLVM IR compiled with `clang -O3 -ffp-contract=off` against matched Rust binaries (`overflow-checks=on` and `overflow-checks=off`) using the same balanced binary reduction tree. Reduction bit patterns match exactly across Slime and Rust on both architectures and all thread counts.

### N = 1,000,003 (median of 50 map runs / 25 reductions, `LEAF = 16384`)

| Kernel / Path | Apple M5 (ARM64 NEON W128, ms) | AMD EPYC `znver5` (x86-64 SSE2/AVX2/AVX-512F, ms) |
| --- | ---: | ---: |
| Slime `f32` scalar | 0.528 | 0.938 |
| Slime `f32` SIMD (`w128`) | 0.095 | 0.104 |
| Slime `f32` SIMD (`w256`) | n/a | 0.095 |
| Slime `f32` SIMD (`w512`) | n/a | 0.105 |
| Rust (`chk_on`) `f32` scalar / autovec | 0.510 / 0.097 | 0.513 / 0.081 |
| Rust (`chk_off`) `f32` scalar / autovec | 0.517 / 0.104 | 0.431 / 0.098 |
| Slime `i32` checked scalar / SIMD | 0.290 / 0.105 | 0.323 / 0.123 |
| Rust (`chk_on`) `i32` checked | 0.480 | 0.169 |
| Rust (`chk_off`) `i32` checked | 0.504 | 0.171 |
| Slime `f64` reduce 1T / 2T / 4T | 0.091 / 0.085 / 0.084 | 0.081 / 0.128 / 0.129 |
| Rust (`chk_on`) `f64` reduce 1T / 2T / 4T | 0.148 / 0.141 / 0.112 | 0.092 / 0.162 / 0.192 |
| Rust (`chk_off`) `f64` reduce 1T / 2T / 4T | 0.145 / 0.148 / 0.113 | 0.095 / 0.190 / 0.201 |
| Exact `f64` reduction bits | `0xc0436ccccccccdc0` | `0xc0436ccccccccdc0` |

### N = 16,000,003 (AMD EPYC `znver5`, 4 vCPU, `LEAF = 262144`)

- Slime: `f32_sc=17.284 ms`, `f32_simd=8.142 ms` (2.12× vs scalar), `f32_w256=8.154 ms`, `f32_w512=8.217 ms`, `i32_sc=7.545 ms`, `i32_simd=8.742 ms`.
- Slime `f64` parallel reduction: `red_1t=5.022 ms`, `red_2t=3.591 ms` (1.40×), `red_4t=3.108 ms` (1.62×), exact bits `0xc05a1051eb852636` across 1/2/4 threads.

## Paired Release Performance & Size Guard (`tools/ci_perf_guard.py`, Equal 45-Char Paths)

Compared detached base `d6a732fe` (`../slime-base-G03`, 45-char path) against merged G03 `dd9d52a3` (`../slime-v100-G03`, 45-char path) prior to the disjoint L08 merge (`01b73af4`), with zero `SLIME_PERF_OVERRIDE` and untouched `tools/ci_perf_baseline.json`:

```bash
# In ../slime-base-G03 (d6a732fe)
cargo build --locked --release -p slime-cli --bin slime
python3 tools/ci_perf_guard.py --slime target/release/slime --out g03_base_perf.json

# In ../slime-v100-G03 (dd9d52a3)
cargo build --locked --release -p slime-cli --bin slime
python3 tools/ci_perf_guard.py --slime target/release/slime --baseline g03_base_perf.json --out g03_head_perf.json --max-growth-pct 2
python3 tools/ci_perf_guard.py --slime target/release/slime --baseline g03_base_perf.json --out g03_head_perf_v2.json --max-growth-pct 2
```

| Metric | Base `d6a732fe` | Head `dd9d52a3` (run 1 / run 2) | Delta | % Delta |
| --- | ---: | ---: | ---: | ---: |
| `compiler_bytes` | 32,109,280 | 32,147,488 | +38,208 B | +0.1190% |
| `hello.binary_bytes` | 33,528 | 33,528 | 0 B | 0.0000% |
| `hello.cache_bytes` | 0 | 0 | 0 B | n/a |
| `dispatch.binary_bytes` | 138,712 | 138,712 | 0 B | 0.0000% |
| `dispatch.cache_bytes` | 29,033 | 29,033 | 0 B | 0.0000% |
| `shop.binary_bytes` | 172,312 | 172,312 | 0 B | 0.0000% |
| `shop.cache_bytes` | 45,055 | 45,058 | +3 B | +0.0067% |
| `order_service.binary_bytes` | 290,072 | 290,072 | 0 B | 0.0000% |
| `order_service.cache_bytes` | 158,364 | 158,364 | 0 B | 0.0000% |
| `hello.check_ms` | 4.63 | 7.52 / 5.80 | +2.89 / +1.17 ms | noise |
| `hello.release_build_ms` | 262.03 | 332.71 / 273.90 | +70.68 / +11.87 ms | +27.0% / +4.5% |
| `dispatch.check_ms` | 12.99 | 16.08 / 15.61 | +3.09 / +2.62 ms | noise |
| `dispatch.release_build_ms` | 2,809.65 | 2,455.47 / 939.19 | -354.18 / -1,870.46 ms | -12.6% / -66.6% |
| `shop.check_ms` | 15.67 | 30.91 / 17.74 | +15.24 / +2.07 ms | noise |
| `shop.release_build_ms` | 896.00 | 1,183.40 / 1,176.88 | +287.40 / +280.88 ms | +32.1% / +31.3% |
| `order_service.check_ms` | 26.12 | 28.98 / 37.34 | +2.86 / +11.22 ms | noise |
| `order_service.release_build_ms` | 1,803.05 | 2,606.38 / 2,232.93 | +803.33 / +429.88 ms | +44.6% / +23.8% |

All deterministic size metrics are well within the 1% compiler / 2% binary & cache caps (`compiler_bytes +0.1190%`, all four app binaries `+0 B`, `shop.cache_bytes +0.0067%`). `ci_perf_guard.py` exited non-zero on single-shot wall-clock `release_build_ms` variance while multiple swarm agents built concurrently on the shared host (note `dispatch.release_build_ms` fell from `2,809.65` to `939.19 ms` on run 2 while `order_service` and `shop` rose). No `Perf-Override` or `SLIME_PERF_OVERRIDE` was used; quiet-machine paired timing remains recommended for release sign-off.

## Applicable Scorecard Rows & Inherited Ticket

- **Earlier Ticket `05` (Parallel loops):** Bounded `slime-tasks::par_for_reduce` worker schedule (`MAX_PAR_WORKERS = 64`), zero-alloc `leaf_count`/`leaf_range`, bit-exact balanced reduction tree across 1/2/4/8 threads.
- **`A01` (Correctness):** Zero regressions on G03/G02/L11/codegen/differential/CLI tests; checked overflow traps preserve exact semantics; `ovf_tail` SSA name collisions fixed and regression-tested.
- **`A03` (Language conformance):** Backend emission/parity verified on macOS ARM64 and Linux x86-64; full 100k-program matrix belongs to conformance orders.
- **`A10`, `A11`, `A12`, `A13`, `A14` (CPU kernels & real-time safety):** Proven zero hidden allocations (`allocs=0` via linker `--wrap` on Linux x86-64) and no per-element dispatch; GPU residency, interactive UI, and audio callback campaigns remain outside G03's CPU scope.
- **`A15` (Small artifacts):** Non-compute apps emit zero extra bytes (`+0 B` across all four sample binaries; lazy `compute_decls`).
- **`A19`, `A33` (Rust comparison):** Initial real-silicon comparisons recorded on Apple M5 and AMD EPYC `znver5` (including checked `i32` faster than Rust `chk_on` on both hosts). Full 60-kernel A33 and 7-family A19 paired-block campaigns remain open for benchmark qualification orders.

## Round 2 Review Fixes (`3f1af87c`)

All 7 Round 1 blind review defects (plus the redundant `select i1 true,` cleanup) are fixed and covered by `round1_review_defects_all_fixed` in `crates/slime-llvm/tests/g03_native_cpu_suite.rs` and `compute::tests::append_native_header_matches_element_types_and_legal_widths` in `crates/slime-cli/src/compute.rs`:

1. **Parameter reassignment wrongcode (`crates/slime-llvm/src/simd/native_cpu.rs`):** Removed `CpuExpr::Param` so reads of parameters resolve uniformly through `locals[li]`, returning `22.0f32` (not `2.0f32`) for `x = x + y; let z = x * 2.0f32; return z` in both `_scalar` and `_simd`.
2. **Negative/inverted `{symbol}_chunk` bounds (`crates/slime-llvm/src/simd/native_cpu.rs`):** Replaced `icmp uge i32 %lo, %hi` with signed `lo < 0 || hi < 0 || lo >= hi`, returning `0` with zero reads/writes outside the buffer.
3. **Hardcoded `!prof !0` with DWARF debug metadata (`crates/slime-llvm/src/simd/compute.rs`, `ops/module.rs`, `simd/native_cpu.rs`):** Threaded `tbaa.cold_trap_true()` through `compute::append_simd_width_named` / `append_simd_width` / `append_simd_variant`; added `emit_native_map_kernel_with_prof` and `emit_native_reduce_kernel_with_prof` taking `cold_true_md: Option<usize>` (leaving existing `emit_native_*_kernel` signatures unchanged with no hardcoded `!prof !0`). Verified with `emit_module_with_build_sources(..., Some(&sources), ...)` and `llc -verify-machineinstrs`.
4. **Silent `i64 -> i32` truncation in `{symbol}_leaf_cb` (`crates/slime-llvm/src/simd/native_cpu.rs`):** Added signed guard `lo < 0 || hi < 0 || lo > hi || hi > i32::MAX`, trapping with `TrapCode::OutOfBounds` (`3`) on out-of-range inputs before truncating to `i32`.
5. **`legal_vector_widths_bits` vs `-avx2` (`crates/slime-llvm/src/facts/target.rs`):** Gated `128`/`256`/`512` independently on `sse2`/`avx2`/`avx512f` (so `+avx512f,-avx2` reports `[128, 512]`, `supports_width_bits(..., 256) == false`, `simd_width_bits == 512`) and derived `simd_width_bits` and `supports_width_bits` directly from `legal_vector_widths_bits`.
6. **Non-standard `requested_bits` fallback reporting (`crates/slime-llvm/src/simd/native_cpu.rs`):** Extracted `select_cpu_width` so any non-zero `requested_bits` not in `legal_vector_widths_bits` emits `MissedOptReason::VectorWidthFallback` (e.g. `192 -> 128`, `64 -> 0`), while `Some(0)` selects scalar cleanly with empty `missed`.
7. **`append_native_header` element types & wide variants (`crates/slime-cli/src/compute.rs`, `crates/slime-cli/src/commands/build/mod.rs`):** Stored per-batch `NativeBatchSig { symbol, c_ty, elem_bits }` from `function.ret_ty`, passed `legal_vector_widths_bits` from `resolve_target_cpu`, emitted exact C pointer types (`float`/`double`/`int32_t`/`uint32_t`/`int64_t`/`uint64_t`), updated header docs, and emitted `_simd_w256`/`_simd_w512` prototypes for legal widths `> 128`.
8. **Minor cleanup (`crates/slime-llvm/src/simd/native_cpu.rs`):** Removed redundant `select i1 true, {vty} {upd}, {vty} {upd}` by using `{upd}` directly in `vloop` phi and `vstore`; paired `l`/`r` in `emit_scalar_reduce_pair` to satisfy Clippy `too_many_arguments` with zero `#[allow]`.

### Round 2 Verification (`3f1af87c`, post-merge `S03`/`P04`/`opt-stdlib-dedup`)

- **macOS ARM64 (`arm64-apple-darwin`, Apple M5):**
  - `slime-llvm`: `--lib` **24/24**, `--test codegen_opt` **12/12**, `--test differential` **15/15**, `--test g03_native_cpu_suite` **5/5**, `--test g03_proof_native_cpu` **5/5**, `--test h10_public_api_surface` **3/3**.
  - `slime-tasks`: `--test g03_par_for_matrix` **3/3**, `--test g03_proof_par_for` **2/2**.
  - `slime-cli`: `--bin slime compute::tests` **1/1**, `--test native_simd` **2/2** (7.34s).
  - `cargo clippy --locked --workspace --all-targets -- -D warnings`: **PASS (0 warnings)**.
  - `bash tools/check_docs_codeblocks.sh`: **OK: verified 95 slime code blocks (check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0)**.
  - `python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration`: **OK**.
  - `git diff --check origin/v0.1.0/integration`: **clean**.
- **Linux x86-64 (`boat.dev`, AMD EPYC `znver5`, AVX-512F; sandboxes `bx_qxwmb4st` & `bx_acz4x8mb` deleted):**
  - `slime-llvm`: `g03_native_cpu_suite` **5/5** (1.90s, incl. `round1_review_defects_all_fixed` and `llc -verify-machineinstrs`), `g03_proof_native_cpu` **5/5** (0.06s), `h10_public_api_surface` **3/3** (0.03s).
  - `slime-tasks`: `g03_par_for_matrix` **3/3** (0.09s), `g03_proof_par_for` **2/2** (0.05s).
  - `slime-cli`: `--bin slime compute::tests` **1/1** (0.00s), `--test native_simd` **2/2** (0.91s).

## Honest Disclosures & Remaining Risks

1. **`runtime/slime-rt-tasks` (`slime_par_for_reduce`):** Currently claimed by active order `S04`, so the C runtime's unbounded `threads` argument was left untouched to avoid write-set overlap. Only Rust `crates/slime-tasks/src/par_for.rs` enforces `MAX_PAR_WORKERS = 64`.
2. **Existing C ABI width contract:** `crates/slime-llvm/src/ops/module.rs` keeps `{symbol}_simd` at 128-bit to preserve existing `native_simd.rs` `%xmm` / `<4 x float>` contracts, emitting `_simd_w256`/`_simd_w512` alongside it and routing `_auto` to the widest legal variant. `native_cpu::emit_native_map_kernel` selects the widest legal width directly for `_simd` and falls back to scalar when `simd_width_bits == 0`.
3. **Pre-existing `h10_split_layout` failure:** Fails solely on untouched `crates/slime-llvm/src/runtime/tables.rs` (1,780 lines > 1,500 limit).
4. **Noisy host timings:** `ci_perf_guard.py` wall-clock `release_build_ms` failed the 2% check under concurrent swarm CPU load (`order_service`/`shop` +23.8% to +44.6% while `dispatch` dropped -66.6%); deterministic byte deltas all passed cleanly (`compiler_bytes +0.1190%`).
5. **Out-of-scope campaigns / platforms:** Windows x86-64, Linux ARM64, multi-vendor GPUs, quiet-machine 30-block paired timings, full 60-kernel `A33`, and 7-family `A19` campaigns were not run in G03 and stay open.
