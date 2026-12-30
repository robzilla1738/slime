# M02 · Gradients of any function

Status: **verified in Mac Slot #33; ready for independent review (`A01`, `A24`)**.

- Base branch commit: `30925b19` (`origin/v0.1.0/integration` moved to `36b45a8e` during execution; clean `merge-tree` verified before PR #183).
- Implementation commit: `5ea6eeb689ce906ff95f0116348bd29dac338bca` (this README update adds the fenced command block and before/after table required by `swarm.py submit`).
- Machine: Apple Silicon macOS (serialized Mac Slot #33).
- Toolchain: `rustc 1.100.1 (20ddd0171 2026-11-25)`.
- Zero `boat.dev` calls; main checkout untouched.

## Scope delivered

1. **MIR automatic differentiation engine** (`crates/slime-mir/src/autodiff/`, exposed via `pub mod autodiff;` in `crates/slime-mir/src/lib.rs`):
   - `mod.rs`: public API (`differentiate_function`, `differentiate_module_fn`, `build_forward_jvp`, `build_reverse_vjp`, `build_reverse_grad`), `DiffMode`, `MemoryBudget`, `AutodiffOptions`, `AutodiffError` (`E_AD_*`), `AutodiffStats`, `AutodiffReport`.
   - `types.rs`: tangent/cotangent type mapping, shadow `@copy` struct synthesis skipping non-differentiable integer/bool metadata fields, mixed-tuple mapping, direct plain-local `emit_accum_into`, `Mat4` index-projection `emit_tangent_add`, and zero-value helpers.
   - `effects.rs`: effect-based safety gating reusing `slime_mir::semantics::infer_mir_contracts` and `slime_mir::ops::table`, call-graph acyclicity/recursion checks, `@fast_math` rejection under `strict_ieee`, forward activity fixpoint, mutable `ColumnsView` rejection, and piecewise/bitcast rejection checks.
   - `cfg.rs`: predecessors, reachability, dominators, natural loops, upward-exposed `loop_entry_live_locals`, single-exit normalization, and bounded direct-callee inlining.
   - `derivatives.rs`: strict IEEE-754 forward and reverse rules for all differentiable `BinOp`, `UnOp`, `CastKind`, and math `MirIntrinsic` (`FAsinF32`, `FAcosF32`, `FAsinF64`, `FAcosF64`) ops, including overflow/underflow-safe `atan2` scaling, `fdiv` quotient rule without `b*b`, `pow(-2, 3)` without calling `log(-2)`, `sqrt(0)` zero-seed guard, `frem` truncation derivative, signed-zero/NaN-aware `fmin`/`fmax` matching `slime_mir::semantics`, and `Mat4` index projections matching `verify/function.rs`.
   - `budget.rs`: `binomial_saturating`, Griewank-Walther `revolve_split`, ABI byte sizing via `slime_mir::layout::type_size_align`, and `plan_loop_budget`.
   - `forward.rs`: forward-mode JVP transformer handling loops, branches, `SwitchInt`, structs, tuples, arrays, vectors, matrices, direct scoped-borrow (`Ref`/`Slice`/`ColumnsView`) bindings without non-`@copy` temps, immutable `ColumnsView` projections (via parallel per-column tangent slice params), and non-recursive direct calls.
   - `reverse.rs`: reverse-mode VJP/`grad` transformer using pure stack locals for acyclic functions, bundled per-block `Columns<Frame>` tapes + minimal multi-pred `pred_tape` (with inlined `Goto` predecessor pushes) for cyclic `MemoryBudget::Unlimited` functions (including entry self-loops), and fixed-size stack checkpoint/window arrays with online stride-doubling compaction for single-loop `MemoryBudget::Bytes` functions. Initializes `scalar_saved` locals in `init_bb`, scopes single-block non-loop shadow borrows inside `rev_blocks[b]` so mutable loans never overlap `exit_bb` (`adj_ret = seed`) or `epilogue`, deduplicates per-block saved plain locals, elides redundant `__ad_svt` copies for unmutated locals, tracks block-local logically-zero adjoints, emits direct plain-local accumulations (`x * x` via exact IEEE-754 `(g * x) + (g * x)`), handles self-updates (`a = a +/- b`, `a = b - a`), and uses path-compressed refcounted single-def/single-use adjoint aliases (`preserve_on_release`).
2. **Standard library module** (`std/grad.slime`):
   - Registered as `StdLayer::Freestanding` slot 55 in `crates/slime-stdlib/src/lib.rs` (updated `ALL_MODULES` assertions `55 -> 56` and `Freestanding` count `11 -> 12` in `crates/slime-stdlib/tests/stdlib_check.rs`, `source_no_tests.rs`, `stdlib_dedup_review.rs`).
   - Provides `@no_alloc` `Dual`/`Dual64`/`DualVec2`/`DualVec3`, `GradResult`/`GradResult64`, `binomial_saturating`, `revolve_split`, `fits_memory_budget`, `central_diff_f64`, `richardson_diff_f64`, `grad_close_f64`, `grad_close_f32`, and 3 inline tests.
3. **Tests added**:
   - `crates/slime-stdlib/tests/m02_grad_runtime.rs`: executes `std/grad.slime` inline tests on `slime-vm` at W32 and W64.
   - `crates/slime-vm/tests/m02_autodiff.rs`: every math op (`f32`/`f64`/`asin`/`acos`/casts) + IEEE-754 edge cases + 50 distinct MIR programs (`p01..p50`, plus `vec_add_sub_div_neg_len` and `mat4_matmul_id` adjoint identity checks) + 10 effect/safety gating negative controls + checkpointing vs unlimited parity + `E_AD_BUDGET_EXCEEDED` + reverse-pass cost ratio assertion (`step_ratio <= 3.0`).

## Empirical verification results (Mac Slot #33)

All Cargo commands ran with `CARGO_BUILD_JOBS=2 nice -n 10` and `--locked --offline` on macOS (serialized Mac Slot #33):

```sh
CARGO_BUILD_JOBS=2 nice -n 10 cargo test --locked --offline -p slime-mir --lib
CARGO_BUILD_JOBS=2 nice -n 10 cargo test --locked --offline -p slime-vm --test m02_autodiff -- --nocapture
CARGO_BUILD_JOBS=2 nice -n 10 cargo test --locked --offline -p slime-stdlib --tests
CARGO_BUILD_JOBS=2 nice -n 10 cargo clippy --locked --offline -p slime-mir -p slime-stdlib -p slime-vm --no-deps --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
```

| Command | Result |
| --- | --- |
| `cargo test --locked --offline -p slime-mir --lib` | **PASS** (`23 passed; 0 failed`, `0.12s`, 0 warnings) |
| `cargo test --locked --offline -p slime-vm --test m02_autodiff -- --nocapture` | **PASS** (`6 passed; 0 failed`, `0.41s`, 0 warnings) |
| `cargo clippy --locked --offline -p slime-mir -p slime-stdlib -p slime-vm --no-deps --all-targets -- -D warnings` | **PASS** (0 warnings, 0 errors, `3.37s`) |
| `cargo test --locked --offline -p slime-stdlib --tests` | **PASS on all M02 and stdlib-core suites** (`m02_grad_runtime`, `module_editions`, `source_no_tests`, `std_prune_review_scanner`, `stdlib_check` incl. formatter round-trip + all bundled tests, `stdlib_dedup_review`, `v03_review_simd_adversarial`, `v03_simd_runtime`). **Pre-existing unrelated failure**: `v05_stdlib::v05_std_modules_check_clean_and_pass_tests_zero_alloc` failed on untouched `std/http.slime` W32 lowering (`E0319`: integer literal out of range for `usize` at byte offset `36684..36709`). |
| `bash tools/check_docs_codeblocks.sh` | **PASS** (`95 slime code blocks: check=11, run=47, compile_fail=37, ignore=0`) |

### Reverse-pass cost ratio before vs after optimization (`reverse_pass_cost_ratio_report_and_budget`)

| Program | Before (initial Mac Slot #33 run) | After (final commit) | Primal steps | Reverse steps | Step ratio | Wall ratio (200 runs) | Bound (`<= 3.00x`) |
| --- | --- | --- | ---: | ---: | ---: | ---: | --- |
| `poly_deg6` (degree-6 polynomial) | `103` steps (`7.92x`), wall `4.51x` | **`39` steps (`3.00x`), wall `2.44x`** | `13` | `39` | **`3.00x`** | **`2.44x`** | PASS |
| `projectile_50` (50-step 2D Euler ODE w/ drag + `sqrt`) | `7411` steps (`6.95x`), wall `5.93x` | **`3074` steps (`2.88x`), wall `2.72x`** | `1066` | `3074` | **`2.88x`** | **`2.72x`** | PASS |

### Checkpointing parity (`memory_budget_checkpointing_matches_unlimited_exactly`)

- Tested `projectile` at `steps = 5, 20, 60` under `MemoryBudget::Bytes(512 | 1024 | 2048)` vs `MemoryBudget::Unlimited`:
  - Exact bit-identical primal output (`to_bits()` equality).
  - Reverse gradient matches `Unlimited` within `1e-12` abs/rel tolerance.
  - `estimated_tape_bytes <= budget`, `checkpointed_loops == 1`, `tape_is_stack_only == true`.
  - `MemoryBudget::Bytes(8)` returns `E_AD_BUDGET_EXCEEDED`.

## Review gates (`A01`, `A24`)

| Gate | Applicable rows / evidence |
| --- | --- |
| `A01` (MIR soundness, borrow/ownership, verification) | Every generated forward/reverse function in `m02_autodiff.rs` (math ops, 50 programs incl. branches/`SwitchInt`/loops/nested loops/structs/tuples/`Swap`/arrays/refs/`ColumnsView`/`Vec*`/`Mat4`/calls, and checkpointed loops) passes `slime_mir::verify_all` with zero diagnostics. Negative controls confirm `E_AD_EFFECTFUL`, `E_AD_FAST_MATH`, `E_AD_RECURSION`, `E_AD_NON_DIFF_OP`, `E_AD_UNSUPPORTED_TYPE`, `E_AD_ALIASED_VIEW`, and `E_AD_BUDGET_EXCEEDED`. |
| `A24` (Strict IEEE-754 & determinism) | Zero `@fast_math` emission; `@fast_math` inputs rejected under `strict_ieee`; `pow(-2, 3) == 12.0`, `pow(0, 1) == 1.0`, `pow(0, 2) == 0.0`, `pow(0, 0) == 0.0`, `atan2` safe at `1e200`/`1e-200`, `sqrt(0)` with zero seed gives `0.0`, `fmin`/`fmax` preserve signed-zero tie-breaking and canonical qNaN, `x * x` reverse uses exact IEEE-754 `(g * x) + (g * x)`. |

## Known scope limits & honest disclosures

- **Surface syntax unwired:** Proposed syntax `let (loss, slope) = grad(simulate)(launch_angle)` is **not** wired into `slime-syntax` / `slime-check` / `slime-lower` (owned by active order `D06`, outside `M02`'s claimed `writes`). Differentiation is exposed via `slime_mir::autodiff` and `std.grad`.
- **Bounded memory mode scope:** `MemoryBudget::Bytes` checkpointing targets single-loop value-state functions; nested loops, multi-loop CFGs, and loops mutating borrowed `Ref`/`Slice` state honestly fail with `E_AD_BUDGET_EXCEEDED` instead of exceeding the memory budget.
- **Cost-ratio scope:** The `<= 3.00x` step ratio and wall-clock ratio were measured on `poly_deg6` and `projectile_50` in `slime-vm` debug builds (`reverse_pass_cost_ratio_report_and_budget`); programs dominated by expensive reverse guards (e.g., `FPow`, `FMin`/`FMax` tie-breaks) or dynamic `Columns` resizing can exceed `3x`.
- **Unrelated pre-existing failure:** `crates/slime-stdlib/tests/v05_stdlib.rs` fails on untouched `std/http.slime` on W32 (`E0319`). `M02` makes zero edits to `std/http.slime` or `v05_stdlib.rs`.
- **Test-file hygiene note:** Earlier `slime-vm` test `m02_autodiff.rs` `.unwrap_err()` calls were replaced with `.expect_err(...)` so `clippy -D warnings` passes cleanly across `slime-mir`, `slime-stdlib`, and `slime-vm`.
