# K02 · Prove time and memory limits

- **Base branch:** `v0.1.0/integration` (started at `706a95cc`, merged `70719960`)
- **Work branch:** `v0.1.0/work/K02-prove-time-and-memory-limits`
- **External requirement (`--open`):** `hardware: two simple boards for the measured worst case`
- **Scope:** `crates/slime-mir/src/bounds/` (`mod.rs`, `model.rs`, `loops.rs`, `analyze.rs`, `asm.rs`), 1-line module export in `crates/slime-mir/src/lib.rs`, new tests/fixtures under `crates/slime-mir/tests/`, and this evidence page. Zero new crate dependencies; zero changes to `Cargo.toml`, `Cargo.lock`, `runtime/`, or compiler backends.
- **Perf override:** none (`SLIME_PERF_OVERRIDE` not used; `tools/ci_perf_baseline.json` untouched)

## Before and after

- **Before (`706a95cc`):** `crates/slime-mir/src/bounds/` did not exist. `slime-mir` had transitive `@no_alloc` / `@real_time` verification (`no_alloc.rs`, `suspension.rs`) and runtime budget tracking (`limits/budget.rs`), while `tools/freestanding/build.py` summed *all* mutually exclusive `.su` frames naively. There was no static worst-case stack call-path analyzer, no bounded heap allocation estimator, no MIR loop-bound inference or step counter, and no chip timing / machine-code WCET analyzer.
- **After:**
  - `model.rs`: `ChipModel::cortex_m4_25mhz()` (ARM Cortex-M4 TRM 3-stage pipeline, FPv4-SP, 25 MHz, 112 B interrupt frame) and `ChipModel::fe310_rv32imac_16mhz()` (SiFive E31 manual, 16 MHz crystal, 64 B trap frame), `AllocPolicy::{ForbidAll, BoundKnown}`, `LoopBoundTable`, `IntRange` closed-interval arithmetic, and ceiling-rounded `cycles_to_ns` conversion.
  - `loops.rs`: Cooper-Harvey-Kennedy dominators, natural loop nesting forest, irreducible cycle rejection (`E_BOUND_IRREDUCIBLE_LOOP`), pre-loop closed-interval propagation, sound induction-variable inference (ascending/descending, stride >= 1, header-tested `while` and single/multi-block post-tested `do-while`, wrapping-safety proof, triangular nested loop closed-form `N*(N-1)/2` and `N*(N+1)/2` sums), and lying stated-bound rejection (`E_BOUND_UNSOUND_LOOP_BOUND`).
  - `analyze.rs`: acyclic call-graph check with iterative 3-color cycle DFS (`E_BOUND_RECURSION`), indirect/foreign/unmodeled-intrinsic rejection (`E_BOUND_INDIRECT_CALL`, `E_BOUND_UNKNOWN_CALL`), transitive `AllocPolicy::ForbidAll` propagation from `@no_alloc`/`@real_time`/`@gpu` roots to callees (`E_BOUND_ALLOCATION`), dynamic/unbounded allocation rejection (`E_BOUND_UNBOUNDED_ALLOC`), bounded constant `Alloc`/`TableNew`/`ColumnsNew` accounting across loops, DAG max call-path stack bytes, per-block execution counts, MIR step/cycle/time bounds, optional hard ceilings (`E_BOUND_LIMIT_EXCEEDED`), and Clang `-fstack-usage` (`.su`) call-path validation rejecting dynamic frames (`E_BOUND_DYNAMIC_STACK`).
  - `asm.rs`: `llvm-objdump -d` parser, ARM Thumb-2 and RV32IMAC instruction-level cycle tables (failing closed on unmodeled opcodes with `E_BOUND_UNKNOWN_INSN`, unresolved calls/indirect jumps with `E_BOUND_INDIRECT_CALL`, and external tail branches with `E_BOUND_UNKNOWN_CALL`), reachable-only CFG construction (ignoring dead alignment padding after `bx lr`/`ret`), shared natural-loop/DAG WCET solver, and dynamic trace scorer (`score_machine_trace`) using the exact same `ChipModel` timings.

## Machine and tool versions

- **Host:** Apple Silicon macOS (arm64)
- **Tools:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, Homebrew `clang 23.1.8`, Homebrew `LLD 23.1.8`, `qemu-system-arm 11.2.0`, `qemu-system-riscv32 11.2.0`, `Python 3.15.3`.
- **Target configs:** `mps2-an386` (`thumbv7em-none-eabihf`, `-mcpu=cortex-m4`, 25 MHz) and `sifive_e` (`riscv32-unknown-none-elf`, `-march=rv32imac_zicsr -mabi=ilp32`, 16 MHz), built with Slime `--release --opt size --emit-llvm` and Clang `-Oz`.

## Reproduction

Run from the repository root with Rust and LLVM 23 first on `PATH` and QEMU 11.2.0 installed:

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo build --locked --offline -p slime-cli --bin slime
SLIME_BIN="$PWD/target/debug/slime" K02_OUT_DIR="$PWD/target/k02_boards" \
  python3 -B crates/slime-mir/tests/k02_measure_boards.py
cargo test --locked --offline -p slime-mir --test k02_bounds --test k02_boards --test g11_proof_realtime --test l06_suspension_proof -- --nocapture
cargo clippy --locked --offline -p slime-mir --all-targets -- -D warnings
```

- **Committed fixture manifest SHA-256:** `4a85e895d9e77edbd07ded49c7d04d411ae5b4ea34363c44985131b84f0b25e7` (`crates/slime-mir/tests/k02_fixtures/manifest.jsonl`, 40 records, local paths stripped; per-image ELF and raw QEMU trace SHA-256 digests are recorded inside each record).
- **Bugs caught and fixed during self-verification:**
  1. Single-block `do-while` loop off-by-one: `test_bi != lp.header` missed single-block post-tested loops where `iv` is updated before the header branch (`def_bi == test_bi`). Fixed in `loops.rs` and verified against the exact small-step MIR oracle.
  2. Transitive `ForbidAll` propagation: `@no_alloc` root calling an unmarked allocating helper was checked with `BoundKnown` instead of `ForbidAll`. Fixed in `analyze.rs` and covered by a regression test.
  3. Dead alignment padding after `bx lr`/`ret` (`0xd4d4 bmi` on Cortex-M4, `unimp` on RV32): `build_asm_cfg` now follows only blocks reachable from entry while still failing closed on reachable external tail branches and indirect jumps.
  4. `c07_branch_clamp_loop` worst-case state on `sifive_e`: feeding a single byte from `state = 0` skipped the upper clamp branch for the first 7 steps (`1.667x` bound/measured). Feeding `[0x1F, 0x1F]` reaches `state = 240` on tick 1 and triggers the clamp path on all 12 steps on tick 2 (`42/43` insns, `1.024x`; `2,875/4,063 ns`, `1.413x`).

## Results

### Focused Rust & Clippy checks

- `slime-mir::k02_bounds`: **8/8 passed** (`0.00s`) — counted loops (up/down/stride-2/stride-3/wrap-safe/zero-iter/branchy) match exact MIR oracle steps; triangular nested loop infers `15` (vs naive `36`) and matches oracle (`20`, exact steps); param-bounded/stated loops and lying stated-bound rejection (`E_BOUND_UNSOUND_LOOP_BOUND`); fail-closed rejections for unbounded data-dependent loop, wrapping overflow loop, irreducible multi-entry cycle, direct and mutual recursion, indirect call, unknown runtime intrinsic (`LockAcquire`), transitive `@no_alloc` violation, and dynamic `Alloc`; bounded `Alloc` inside loop (`4 * 32 = 128 B`); call-chain `.su` stack max (`16 + 64 + 112 = 192 B`, rejecting `dynamic`); stack limit exceeded; ceiling `cycles_to_ns`; single- and nested-loop machine WCET matching exact traces on Thumb-2 and RV32IMAC; rejections for missing machine loop bound, unknown opcode, external tail branch, and indirect `bx r3`.
- `slime-mir::k02_boards`: **40/40 passed** (`1.23s`, `max_insn_ratio=1.080x`, `max_time_ratio=1.413x`, zero cases below measured, zero cases above `1.500x`).
- `slime-mir::g11_proof_realtime`: **5/5 passed** (`0.00s`).
- `slime-mir::l06_suspension_proof`: **4/4 passed** (`0.00s`).
- `cargo clippy --locked --offline -p slime-mir --all-targets -- -D warnings`: **0 warnings, exit 0**.

### 20 control loops on Cortex-M4 (25 MHz) and SiFive FE310 RV32IMAC (16 MHz)

Every image booted in QEMU 11.2.0, matched its independent Python host oracle across all ticks, recorded zero missed timer ticks, and stayed inside its static stack bound (`40 / 136 B` on M4, `40 / 144 B` on M4 `c18_uart_checksum` with `8 B` `push {r7, lr}` frame, `100 / 144 B` on FE310). Times below apply each chip's documented TRM/manual instruction timings identically to the QEMU dynamic trace and the static CFG bound (ceiling-rounded to `ns`). Note: Clang `-Oz` unrolled 18/20 loops on M4 and 19/20 on FE310; `mps2-an386/c18_uart_checksum` (1 back-edge) and `sifive_e/c15_gcd_bounded` (7 back-edges) remained explicit machine loops and used stated header bounds.

| Loop | Cortex-M4 insns (m/b) | M4 cycles (m/b) | M4 ns (m/b, ratio) | M4 flash | FE310 insns (m/b) | FE310 cycles (m/b) | FE310 ns (m/b, ratio) | FE310 flash |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `c01_fixed_sum` | 3/3 | 5/5 | 200/200 (1.000x) | 652 B | 4/4 | 6/6 | 375/375 (1.000x) | 932 B |
| `c02_countdown_decay` | 14/14 | 16/16 | 640/640 (1.000x) | 696 B | 26/26 | 28/28 | 1750/1750 (1.000x) | 1000 B |
| `c03_stride2_mix` | 32/32 | 34/34 | 1360/1360 (1.000x) | 740 B | 32/32 | 34/34 | 2125/2125 (1.000x) | 1016 B |
| `c04_stride3_hash` | 7/7 | 9/9 | 360/360 (1.000x) | 668 B | 8/8 | 14/14 | 875/875 (1.000x) | 948 B |
| `c05_crc8_byte` | 42/42 | 44/44 | 1760/1760 (1.000x) | 744 B | 50/50 | 54/54 | 3375/3375 (1.000x) | 1048 B |
| `c06_popcount_loop` | 33/33 | 35/35 | 1400/1400 (1.000x) | 744 B | 48/48 | 50/50 | 3125/3125 (1.000x) | 1048 B |
| `c07_branch_clamp_loop` | 54/54 | 56/56 | 2240/2240 (1.000x) | 760 B | 42/43 | 46/65 | 2875/4063 (1.413x) | 1140 B |
| `c08_pid_window` | 46/46 | 48/48 | 1920/1920 (1.000x) | 788 B | 52/54 | 58/64 | 3625/4000 (1.103x) | 1080 B |
| `c09_moving_avg_div` | 7/7 | 20/20 | 800/800 (1.000x) | 664 B | 8/8 | 46/46 | 2875/2875 (1.000x) | 948 B |
| `c10_pwm_ramp` | 2/2 | 4/4 | 160/160 (1.000x) | 648 B | 2/2 | 4/4 | 250/250 (1.000x) | 928 B |
| `c11_nested_4x4` | 3/3 | 5/5 | 200/200 (1.000x) | 652 B | 4/4 | 6/6 | 375/375 (1.000x) | 932 B |
| `c12_nested_triangular` | 17/17 | 19/19 | 760/760 (1.000x) | 696 B | 20/20 | 22/22 | 1375/1375 (1.000x) | 980 B |
| `c13_early_exit_search` | 98/98 | 130/130 | 5200/5200 (1.000x) | 896 B | 52/52 | 84/84 | 5250/5250 (1.000x) | 1148 B |
| `c14_debounce_filter` | 48/48 | 50/50 | 2000/2000 (1.000x) | 792 B | 70/70 | 72/72 | 4500/4500 (1.000x) | 1108 B |
| `c15_gcd_bounded` | 30/30 | 111/111 | 4440/4440 (1.000x) | 740 B | 50/54 | 292/326 | 18250/20375 (1.116x) | 956 B |
| `c16_parity_fold` | 13/13 | 15/15 | 600/600 (1.000x) | 688 B | 21/21 | 23/23 | 1438/1438 (1.000x) | 980 B |
| `c17_kalman_1d_int` | 24/24 | 26/26 | 1040/1040 (1.000x) | 728 B | 38/38 | 40/40 | 2500/2500 (1.000x) | 1020 B |
| `c18_uart_checksum` | 120/120 | 128/128 | 5120/5120 (1.000x) | 804 B | 151/151 | 153/153 | 9563/9563 (1.000x) | 1368 B |
| `c19_isqrt_newton` | 62/62 | 152/152 | 6080/6080 (1.000x) | 808 B | 49/49 | 307/307 | 19188/19188 (1.000x) | 1056 B |
| `c20_two_stage_pipeline` | 49/49 | 51/51 | 2040/2040 (1.000x) | 788 B | 66/66 | 68/68 | 4250/4250 (1.000x) | 1108 B |

### Compiler size cost

Measured on the same machine (`CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0`, debug `slime` binary):

- Baseline (`706a95cc`): `149,893,312 B`
- With K02 (`slime_mir::bounds`): `149,857,312 B` (**`-36,000 B / -0.0240%`**)
- Codegen / guarded applications / runtime libraries are untouched.

## Still open and risks

- **`--open` (external hardware, per `OWNER-LIST.md`):** Physical worst-case timing runs on two real boards (one Cortex-M4 and one RISC-V FE310 or equivalent simple chips) using hardware cycle counters (`DWT->CYCCNT` / `mcycle`) or oscilloscope/logic-analyzer capture remain open. QEMU does not model flash wait states, bus contention, pipeline hazard bubbles, or data-dependent early-out latencies for `SDIV`/`UDIV` (modeled uniformly at worst-case 12 cycles on Cortex-M4) and `DIV`/`REM` (33 cycles on E31).
- Automatic machine-code loop-bound extraction (matching compiler-unrolled/transformed loop counters back to MIR loop bounds without supplying header addresses) is left as follow-up; `analyze_machine_wcet` requires explicit header-address bounds for loops that remain in assembly and fails closed otherwise.
- `crates/slime-mir/src/bounds/` is not yet wired to a `slime` CLI subcommand or `tools/freestanding/build.py` (outside K02's owned directory).
- Scorecard rows A01 and A14: K02 contributes static sound worst-case bounds and fail-closed rejections; full workspace qualification, physical audio-interface runs, and hardware timing runs remain open.

## Round 2 fixes (addressing independent review `#63`)

1. **`crates/slime-mir/src/bounds/loops.rs` (single-block `cmp` before `inc`):** `extract_iv_step` now returns `(step, wraps, def_bi, def_stmt_idx)`, and `find_cmp_stmt_idx` locates the exit comparison inside `test_bi`. When `def_bi == test_bi`, `is_post_tested` is true only when `def_stmt_idx < cmp_stmt_idx` (so single-block `cmp` before `inc` keeps `max_back_edges = 10`, not `9`).
2. **`crates/slime-mir/src/bounds/loops.rs` (triangular nested loop soundness):** added `is_post_tested` and `def_bi` to `InductionInfo` and gated triangular tightening on `!p_ind.is_post_tested` and `!can_reach_before_target(func, idx_of, p_lp, p_ind.def_bi, lp.header)`. When the outer IV increments before the inner loop header (or the outer loop is post-tested), triangular tightening is skipped so the analyzer computes a conservative upper bound (`max_back_edges = 4`, `triangular_total_back_edges = None`) or fails closed (`E_BOUND_UNBOUNDED_LOOP`).
3. **`crates/slime-mir/src/bounds/asm.rs` (Thumb-2 indirect `pc` writes):** `thumb_branch_kind` now rejects `ldm*` with `pc` in the register list, `rfe*`, and any instruction whose first operand targets `pc`/`r15` (`mov pc, r0`, `ldr pc, [sp], #4`, `add pc, r0`, etc.) as `BranchKind::Indirect` (`E_BOUND_INDIRECT_CALL`).
4. **`crates/slime-mir/src/bounds/asm.rs` (register list ranges & token check):** `reg_list_regs` expands `rA-rB` ranges (supporting `r0..=r15`, `sb`, `sl`, `fp`, `ip`, `sp`, `lr`, `pc`) and fails closed (`E_BOUND_UNKNOWN_INSN`) on malformed/inverted tokens; `push {r4-r7, lr}` / `pop {r4-r7, pc}` counts 5 registers each (`6 + 8 = 14` cycles). Replaced substring `"pc"` checks with exact token membership.
5. **Non-blocking notes from `#63`:** `asm.rs` charges taken branch cycles on `target != u + 1` or when `BranchKind::Cond(addr)` explicitly targets `blocks[t].start_addr`; `analyze.rs` records `call_cleanup` drop functions only in `max_callee_stack` because MIR `call_cleanup` runs on unwinding/trap cleanup paths rather than normal return paths.

### Round 2 verification

```sh
cargo test --locked --offline -p slime-mir --test k02_bounds --test k02_boards --test g11_proof_realtime --test l06_suspension_proof -- --test-threads=1
cargo clippy --locked --offline -p slime-mir --all-targets -- -D warnings
```

- `k02_bounds`: 9/9 passed (`0.00s`, incl. `spruce_review_round2_soundness_regressions` covering all 4 fixes).
- `k02_boards`: 40/40 passed (`0.01s`).
- `g11_proof_realtime`: 5/5 passed (`0.00s`).
- `l06_suspension_proof`: 4/4 passed (`0.00s`).
- `cargo clippy --locked --offline -p slime-mir --all-targets -- -D warnings`: exit 0, 0 warnings.
