# M02 · Gradients of any function

Status: **PR #183 (`f6591a3c`) merged into `v0.1.0/integration`; post-Candidate #2 (`dcf92ece`) closure fixes verified on E2B Linux x86-64 (`rustc 1.101.0` / `clippy 0.1.101`)**.

- Base branch commit: `30925b19` (`origin/v0.1.0/integration` moved to `40822126` post-PR #184; clean `merge-tree` verified before R2 submission).
- R1 implementation commit: `5ea6eeb689ce906ff95f0116348bd29dac338bca` / R1 submitted commit: `6f5ea0b56269ce75602380510091ff080a54f19e` (returned for 8 concrete defects).
- Machines / toolchains:
  - R1: Apple Silicon macOS (serialized Mac Slot #33), `rustc 1.100.1 (20ddd0171 2026-11-25)`.
  - R2: E2B Linux x86-64 (`slime-linux-x64-v2`, auto-killed), `rustc 1.101.0 (4fe83d837 2026-12-22)`, `clippy 0.1.101 (4fe83d837d 2026-12-22)`.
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

## Round 2 fixes (addressing all 8 review defects)

1. **`reverse.rs` + `cfg.rs` (`Call { dst }` & indirect `&mut` writes):** `record_term_defs` added to `written_in_block`, `written_anywhere`, `may_overwrite`, and `check_written_after`; `collect_indirectly_mutated_locals` forces saving and invalidates `last_snap` across `*r = ...`, `s[i] = ...`, and `Swap` through scoped borrows.
2. **`reverse.rs` (`emit_rev_intrinsic_call` reused slots):** switched from `n.slots.first()` to `SavedBundle::from_need(need, load_saved).unary`.
3. **`reverse.rs` + `cfg.rs` + `budget.rs` (checkpointing soundness & ABI budget):** added `saved_ret` snapshot copied at `exit_bb` before any replay; computed `post_blocks` forward from `lp.body` (rejecting re-entry into `lp.header` or non-post `exit_bb`) and routed bypass edges via `rev_post_targets`; rejected `ColumnsView`/`Borrow`/`Subslice` aliases in checkpoint mode; updated `loop_entry_live_locals` to `record_stmt_plain_defs`/`record_term_plain_defs`; updated `loop_mutates_borrowed_state` to check `Terminator::Call`; added `struct_abi_bytes` + actual array ABI size check against `MemoryBudget::Bytes`; re-checked `cur_iter % cp_stride == 0` after compaction doubles `cp_stride`.
4. **`reverse.rs` (mixed-tuple borrow, loop `Subslice`, scoped-borrow lifetime):** handled all `Projection::{Deref, Field, Index, Downcast}` variants while tracking `cur_ty` (pushing tuple `Field` only when `cnt > 1`); rejected loop-internal `Subslice` with `E_AD_ALIASED_VIEW`; propagated `Rvalue::Use` scoped-borrow aliases; scheduled single-block non-loop shadow borrows right before their first reverse use (`rev_stmt_shadows[(b, last_use_si)]`) so exclusive loans never overlap root reads/writes between `def_si` and `last_use_si`, `exit_bb`, or `epilogue`.
5. **`forward.rs` (callee `ColumnsView` arity & inactive borrow arg):** introduced `CalleeTanSpec` (`Vec<(usize, Option<u32>)>`) forwarding per-column tangent slices by position; rejected inactive scoped-borrow callee arguments instead of emitting `ConstValue::Unit`.
6. **`effects.rs` (`compute_activity` backward propagation):** propagated activity backward through mutable `Subslice`, `ColumnsProject`, `BufferView`, `Use` of mutable `Ref`/`Slice`/`ColumnsView`, and `Terminator::Call` mutable borrow args.
7. **`effects.rs` (effect-gating gaps):** rejected `Rvalue::TableGetMut` (`E_AD_EFFECTFUL`) and checked `ColumnsView { mutable: true }` on all root and callee params (`E_AD_ALIASED_VIEW`).
8. **`std/grad.slime` (IEEE-754 `Dual::min`/`max` + `Dual64`):** matched `extrema_selector` on `NaN` and `-0.0`/`+0.0` (via `1.0 / x < 0.0`); added `abs`/`min`/`max`/`floor`/`ceil`/`round` to `Dual64`. Added `r2_review_defect_regressions` (7 cases) in `crates/slime-vm/tests/m02_autodiff.rs` and `dual min max preserve ieee754 nan and signed zero` in `std/grad.slime`.

## Empirical verification results (R2, E2B Linux x86-64 `slime-linux-x64-v2`)

```sh
cargo test --locked -p slime-mir --lib
cargo test --locked -p slime-vm --test m02_autodiff -- --nocapture
cargo test --locked -p slime-stdlib --test m02_grad_runtime --test stdlib_check --test source_no_tests --test stdlib_dedup_review
cargo clippy --locked -p slime-mir -p slime-stdlib -p slime-vm --no-deps --all-targets -- -D warnings
```

| Command | R2 Result (`rustc 1.101.0`, Linux x86-64) |
| --- | --- |
| `cargo test --locked -p slime-mir --lib` | **PASS** (`23 passed; 0 failed`, `0.19s`, 0 warnings) |
| `cargo test --locked -p slime-vm --test m02_autodiff -- --nocapture` | **PASS** (`7 passed; 0 failed`, `0.69s`, 0 warnings; incl. `r2_review_defect_regressions`) |
| `cargo test --locked -p slime-stdlib --test m02_grad_runtime` | **PASS** (`1 passed; 0 failed`, `0.07s`) |
| `cargo test --locked -p slime-stdlib --test source_no_tests` | **PASS** (`2 passed; 0 failed`, `0.59s`) |
| `cargo test --locked -p slime-stdlib --test stdlib_check` | **PASS** (`5 passed; 0 failed`, `3.40s`; formatter round-trip + all bundled tests) |
| `cargo test --locked -p slime-stdlib --test stdlib_dedup_review` | **PASS** (`3 passed; 0 failed`, `0.54s`) |
| `cargo clippy --locked -p slime-mir -p slime-stdlib -p slime-vm --no-deps --all-targets -- -D warnings` | **PASS** (0 warnings, 0 errors, `13.23s`) |
| `bash tools/check_docs_codeblocks.sh` | **PASS in R1** (`95 slime code blocks: check=11, run=47, compile_fail=37, ignore=0`, zero `.slime` doc blocks modified in R2). Inside E2B v2 its internal `--offline` cargo call stopped on uncached `allocator-api2 v0.2.22`. |

### Reverse-pass cost ratio before vs after optimization (`reverse_pass_cost_ratio_report_and_budget`)

| Program | Before (initial Mac Slot #33 run) | R1 (Mac Slot #33) | R2 (E2B Linux x86-64) | Primal steps | Reverse steps | Step ratio | Bound (`<= 3.00x`) |
| --- | --- | --- | --- | ---: | ---: | ---: | --- |
| `poly_deg6` (degree-6 polynomial) | `103` steps (`7.92x`), wall `4.51x` | `39` (`3.00x`), wall `2.44x` | **`39` (`3.00x`), wall `2.34x`** | `13` | `39` | **`3.00x`** | PASS |
| `projectile_50` (50-step 2D Euler ODE w/ drag + `sqrt`) | `7411` steps (`6.95x`), wall `5.93x` | `3074` (`2.88x`), wall `2.72x` | **`3074` (`2.88x`), wall `2.45x`** | `1066` | `3074` | **`2.88x`** | PASS |

### Earlier R1 Mac Slot #33 notes

- R1 also ran `v03_review_simd_adversarial`, `v03_simd_runtime`, and `module_editions` (all PASS). Pre-existing unrelated failure: `v05_stdlib::v05_std_modules_check_clean_and_pass_tests_zero_alloc` failed on untouched `std/http.slime` W32 lowering (`E0319`: integer literal out of range for `usize` at byte offset `36684..36709`).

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

## Closure fixes (branch `v0.1.0/fix/m02-closure` off `dcf92ece`)

1. **`reverse.rs` (`last_use_si` terminator scan + reborrow alias tracking):** extended single-block non-loop shadow borrow scheduling to scan `bb.terminator` via `record_term_reads`/`record_term_defs` (emitting `rev_term_shadows[b]` before `emit_rev_intrinsic_call`), and to follow `Rvalue::Borrow`/`Rvalue::Subslice` chains (falling back to `shadow_by_pos` if a derived alias escapes the block). Added regressions `term_only_borrow_shadow` and `term_chained_reborrow_shadow` in `closure_regressions_terminator_shadow_and_budget_frames`.
2. **`m02_autodiff.rs` (`p40` / `p41` VM execution):** replaced verify-only checks with VM wrapper execution (`run_p40_fwd`/`run_p40_rev` for immutable `&f64` param, `run_p41_fwd`/`run_p41_rev` for immutable `ColumnsView` projection param using `ColumnsNew`/`ColumnsPush`/`ColumnsProject`/`Subslice`), verifying bit-identical primal outputs and `1e-12` gradient match for both forward JVP and reverse `grad`.
3. **`budget.rs` + `reverse.rs` (`MemoryBudget::Bytes` scalar frames & multi-loop accounting):** reserved `2 * eff_frame` bytes for scalar `iter_frame` (`__ad_cur_fr`) and `exit_frame` (`__ad_exit_fr`) inside `plan_loop_budget`, included both locals in `actual_peak_bytes` in `build_checkpointed_reverse`, extracted `loop_frame_and_state_bytes` using `topo_sort_subset` (matching `build_checkpointed_reverse`'s exact field order/padding), and updated the multi-loop/nested `E_AD_BUDGET_EXCEEDED` path to sum per-loop ABI frame, state, and scalar frame bytes instead of hardcoding `8 B`. Added assertions in `memory_budget_checkpointing_matches_unlimited_exactly` and `closure_regressions_terminator_shadow_and_budget_frames`.
4. **`m02_autodiff.rs` (`projectile_100` cost assertion):** extended `reverse_pass_cost_ratio_report_and_budget` with `projectile_100` (`step_ratio <= 3.00x`) and recorded both debug and release wall-clock ratios below.
5. **R2 review fixes (addressing PR #219 R1 `#1942`):**
   - `reverse.rs`: added `shadow_captures` + `shadow_capture_locals` (zero-initialized in `init_bb`, assigned at `si` in `fwd_blocks[b]`) to snapshot non-const `Projection::Index(il)` locals in `Rvalue::Borrow` and non-const `start`/`end` operands in `Rvalue::Subslice` before deferred terminator/reverse shadow borrows run; forced `Type::Ref { mutable: true, inner }` on local immutable `&T` shadow adjoint refs (fixing pre-existing `E_TYPE_MISMATCH`/`E_MUTABILITY`); aligned multi-loop `E_AD_BUDGET_EXCEEDED` accounting with `fb.max(4)` / `sb.max(4)`; emitted `rev_term_shadows` using `bb.terminator.span()`.
   - `budget.rs`: replaced saturating arithmetic and `loop_buf_limit * 2 / 5` with `checked_mul(2)` / `checked_add` (`E_AD_BUDGET_EXCEEDED` on overflow), `limit - scalar_frame_bytes`, and `((loop_buf_limit as u128) * 2 / 5) as usize`.
   - `m02_autodiff.rs`: added `term_borrow_index_overwritten`, `term_subslice_start_overwritten`, `term_two_imm_aliases`, and `plan_loop_budget` `usize::MAX` overflow/underflow checks.

### Closure verification results (E2B Linux x86-64 `slime-linux-x64-v2`, `rustc 1.101.0`, `clippy 0.1.101`)

| Command | Result |
| --- | --- |
| `cargo test --locked -p slime-mir --lib` | **PASS** (`24 passed; 0 failed`, `0.20s`) |
| `cargo test --locked -p slime-vm --test m02_autodiff -- --nocapture` | **PASS** (`8 passed; 0 failed`, `2.00s`; `p40`/`p41` executed in VM + closure regressions) |
| `cargo test --locked -p slime-vm --test m02_review_adversarial -- --nocapture` | **PASS** (`4 passed; 0 failed`, `0.01s`) |
| `cargo test --locked --release -p slime-vm --test m02_autodiff reverse_pass_cost_ratio_report_and_budget -- --nocapture` | **PASS** (`1 passed; 0 failed`, `0.37s`) |
| `cargo clippy --locked -p slime-mir -p slime-vm --no-deps --all-targets -- -D warnings` | **PASS** (`0 warnings, 0 errors`, `8.94s`) |

| Program (closure run `iqiq4g6qa1h7gmy4ogm4x`) | Primal steps | Reverse steps | Step ratio (`<= 3.00x`) | Debug wall ratio | Release wall ratio |
| --- | ---: | ---: | ---: | ---: | ---: |
| `poly_deg6` | `13` | `39` | **`3.00x`** | `2.43x` | `2.56x` |
| `projectile_50` | `1066` | `3074` | **`2.88x`** | `3.06x` | `2.96x` |
| `projectile_100` | `2116` | `6074` | **`2.87x`** | `3.42x` | `3.02x` |

Note: E2B sandboxes `ix24njtwr9xh1xj0ck64j` (initial run caught `E_COPY_NON_COPY` on `r_adj` in the new `p40` test wrapper; fixed via `Operand::Move`) and `iqiq4g6qa1h7gmy4ogm4x` (R1 all green) were both auto-killed (`E2B_KILLED`). R2 verification (`ij6dxfhtjei1hmqwl2w6z`, auto-killed, `E2B_EXIT=0`): `slime-mir --lib` **24/24** (`0.19s`), `m02_autodiff` **8/8** (`2.15s`, debug cost ratios `poly_deg6` `3.00x / 1.80x wall`, `projectile_50` `2.88x / 2.43x wall`, `projectile_100` `2.87x / 3.17x wall`), `m02_review_adversarial` **4/4** (`0.02s`), `clippy -p slime-mir -p slime-vm --no-deps --all-targets -- -D warnings` **0w/0e** (`10.22s`). No `.md` files scanned by `tools/check_docs_codeblocks.sh` (`skills/slime/SKILL.md`, `docs/spec/**`, `docs/book/**`) were modified.

## Known scope limits & honest disclosures

- **Surface syntax wired (`v0.1.0/fix/m02-grad-syntax` off Cand #3 `f5646d35`):** Proposed syntax `let (loss, slope) = grad(simulate)(launch_angle)` is now wired end-to-end across `slime-hir` (`BuiltinSym::FnGrad`), `slime-check` (`calls/mod.rs`, `checker/access.rs`), and `slime-lower` (`grad.rs`, `mir_lower.rs`, `core/types.rs`, `calls/direct.rs`) onto `slime_mir::autodiff::build_reverse_grad` (user `fn grad` / locals still shadow `BuiltinSym::FnGrad` via `paths.rs`). Active ref/view/struct/mixed-tuple/generic/method targets are explicitly rejected with `E_AD_*` diagnostics. E2E testing also uncovered and fixed two real bugs in `crates/slime-mir/src/autodiff/reverse.rs`: pre-write `SavedExpr::{Lhs, Rhs, Unary}` snapshots now copy (`copy_saved_operand`), acyclic non-entry locals are saved to `init_bb`-initialized slots (preventing `MaybeMoved` at reverse joins), and `remap_stmt_basic` converts `Operand::Move` to `Operand::Copy` on `Copy` types (`map_primal_operand`). Verified on E2B `slime-linux-x64-v2` (`i99qq76xp068ohbpdqq3f`): `clippy` 5 crates **0w/0e**, `m02_grad_syntax` **2/2** (check + VM + JIT + native `--release` + 12 diagnostics), `m02_autodiff` **8/8**, `m02_review_adversarial` **4/4**, `m02_grad_runtime` **1/1**, `stdlib_check` **5/5**, `map_explain_e2e` **3/3**. Note: `docs/spec` refresh awaits post-freeze regeneration.
- **Bounded memory mode scope:** `MemoryBudget::Bytes` checkpointing targets single-loop value-state functions (now accounting for scalar `iter_frame` + `exit_frame` alongside `cp_buf` + `win_buf`); nested loops, multi-loop CFGs, and loops mutating borrowed `Ref`/`Slice` state honestly fail with `E_AD_BUDGET_EXCEEDED` reporting per-loop ABI frame/state/scalar-frame byte totals instead of exceeding the memory budget.
- **Cost-ratio scope:** Step ratios stay at or below `3.00x` (`poly_deg6` `3.00x`, `projectile_50` `2.88x`, `projectile_100` `2.87x`). Wall-clock ratios depend on `ColumnsPush`/`ColumnsPop` frame overhead vs scalar ALU cost in `slime-vm`: release builds measured `2.56x` (`poly_deg6`), `2.96x` (`projectile_50`), and `3.02x` (`projectile_100`), while unoptimized debug builds measured `2.43x` / `3.06x` / `3.42x` (previous R2 run measured `2.45x` on `projectile_50`). Wall-clock ratio is therefore reported rather than gated as a hard `<= 3.0x` debug assertion. Programs dominated by expensive reverse guards (e.g., `FPow`, `FMin`/`FMax` tie-breaks) or dynamic `Columns` resizing can exceed `3x`.
- **Prior `v05_stdlib` failure resolved:** PR #196 (`56efc0ef`, `ci-platform-team PR-B`) fixed the unrelated W32 `E0319` failure in `std/http.slime` on `v0.1.0/integration` (`dcf92ece`). `M02` makes zero edits to `std/http.slime` or `v05_stdlib.rs`.
- **Test-file hygiene note:** Earlier `slime-vm` test `m02_autodiff.rs` `.unwrap_err()` calls were replaced with `.expect_err(...)` so `clippy -D warnings` passes cleanly across `slime-mir`, `slime-stdlib`, and `slime-vm`.
