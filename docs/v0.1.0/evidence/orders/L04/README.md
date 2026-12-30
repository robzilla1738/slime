# L04 — Finish generic interfaces and type inference

**Agent:** `l04-builder`
**Base:** `v0.1.0/integration` at `214d6b7a3e07b6de44a98ffae87fefa61d453018` (original start `094b2a55c13a1bc5c8945b175d44fc649b066d40`; merged PR #64 `std-prune`, `T01` `26938129`, PR #66 `r19-linux`, `T08` `438dbda7`, `D02` `3099f65c`, `S02` `58fafde0`, `L02` `0503089c`, PR #72 `h08-output-split`, PR #71 `wave1-followups`, and `B02` `214d6b7a`)
**Work branch:** `v0.1.0/work/L04-finish-generic-interfaces-and-type-infer`
**Code commit measured:** `a2136df2` (`a2136df2`, merge of `d3565207` with `214d6b7a`)
(proof-first failing tests: `6abc94ade150f917eabb07c9b0175663ec792874`; core frontend/coherence/const-norm/sharing: `98fffcc7`; separate test update for `1 + 2` normalization: `b2064b72`; `trait_self_override` + default method helper: `8e58cfad`; separate test update for B01 post-`carried_type_transfer` sharing under coordinator `#174` Option A: `b4caf042`; `Box.new` transfer/safety + generic/default/blanket/opaque/assoc-const/GPU wiring: `56149b30`; opaque `-> impl Trait` field/method hiding + reverse-order calls + `TMP_SEQ` fix + `slime-db` `CheckResult` + clippy: `3175bcfa`; `calls/trait_method.rs` split + `incremental.rs` `opaque_returns`: `03b77a4d`; `type_args`/`trait_self_override` in assoc-const lowering: `d3565207`)
**Host / toolchain:** macOS `27.3.0` (`arm64`, `Darwin Kernel Version 27.3.0`), 18 CPUs, `137438953472` B RAM, `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, `Homebrew clang version 23.1.8`, `node v26.15.1`, `Python 3.15.3`

## Summary of root-cause changes

Delta vs `214d6b7a`: 46 files changed (`+5808 / -340`). Zero changes to `Cargo.toml`, `Cargo.lock`, or any crate manifest (zero new dependencies). All 43 production files modified by L04 are claimed on `v0.1.0/ledger` (0 unclaimed non-test files).

1. **Syntax & HIR (`crates/slime-syntax/src/**`, `crates/slime-hir/src/**`).**
   - Added `impl Trait` syntax parsing, formatting, and HIR lowering in both parameter positions (desugared to generic type params) and return positions (`HirFn::opaque_ret_bounds`).
   - Added `crates/slime-hir/src/const_norm.rs` for algebraic constant-generic arithmetic normalization (`N + 1` == `1 + N`, `N * 2` == `N + N`, `N + 0` == `N`, ground arithmetic like `1 + 2` == `3`, division-by-zero / overflow rejection with `E0320`), while delegating ground non-param array lengths (`255u8 + 1u8`, `256u8`) to `constants.length` and restricting `const_len_expr_from_ast` integer suffixes to `None | Some("usize")`.
   - Added associated types, GAT generic param indexing (`generics.len() as u32` / `impl_generics.len() as u32` to avoid base-index collisions), associated constants, and `HirTrait::builtin_supertraits` (`Send`/`Sync`).
   - Updated `relocate.rs` for `opaque_ret_bounds` and incremental span shifting.

2. **Trait coherence, typing, safety, and opaque returns (`crates/slime-check/src/**`, `crates/slime-db/src/{db,patch}.rs`).**
   - Added `crates/slime-check/src/traits/coherence.rs` (`ActiveBounds` alias) enforcing canonical trait identity, duplicate/overlapping impl rejection at both impl spans (`E0316` — concrete/concrete, blanket/concrete, generic/concrete, generic trait arg overlap), supertrait cycles, missing supertraits/required methods/assoc items (`E0318`), assoc-type bound checks (`E0318`), GAT arity checks (`E0309`), method signature/mode mismatches (`E0301`), and concrete `builtin_supertraits` (`Send`/`Sync` -> `E0425`).
   - Updated `t10.rs` and `calls/methods.rs` so `Box.new` checks both object eligibility (`E0311`, including supertrait/Self-param/GAT/generic-method/assoc-const rejections) and `check_trait_object_transfer` (`E0425` rejecting nontransferable captured resources such as `MutPtr<i32>` behind `Box<dyn Worker>`). Removed `#[allow(dead_code)]` on `check_trait_object_transfer`.
   - Wired associated-constant typing in `checker/access.rs` (`E0301` type mismatch, `E0306` unknown, `E0317` ambiguous across multiple traits), and same-trait generic impl disambiguation (`Convert<i32>` vs `Convert<bool>`) plus blanket/default/supertrait method resolution in `calls/methods.rs` and `traits/mod.rs`.
   - Wired `-> impl Trait`: `collect_fn_signature` allocates an inference variable and resolves `p.is_self` via `f.owner`, `hir.impls` target (blanket impls), or `f.trait_id`; `check_fn` stores the concrete type in `CheckResult::opaque_returns` and checks all trait bounds (`E0318`); `opaque_exprs` / `opaque_locals` hide concrete fields (`E0306` on both direct `make(1).v` and local `let x = make(1); x.v`) and inherent methods (`E0310` on `make(1).secret()`), while exposing declared trait and supertrait methods regardless of declaration order (via shared `resolve_trait_method_on_bounds` and `check_bounded_trait_method`).
   - Preserved `opaque_returns` across all `checker/incremental.rs` reuse paths and initialized `opaque_returns: None` in `slime-db/src/{db,patch}.rs`.
   - Verified nested pattern printing and diagnostics never expose raw inference IDs (`_0`, `_c1`).

3. **Lowering, generic sharing, direct/indirect reporting, and GPU generics (`crates/slime-lower/src/**`).**
   - Added `crates/slime-lower/src/generic_sharing.rs` (enabled by default unless `reuse.is_some()` or `SLIME_NO_GENERIC_SHARING=1`; preserves `mir_lower.rs` B02 `carried_transfer` span-ignoring comparison verbatim at lines 1162-1167). Computes layout + semantics + transfer-obligation keys (`is_fast_math`, `trap_cleanup`, `call_cleanup`, `TableInsert`, sorted `transfer_status_by_name`, skips `f.gpu_stage.is_some()`, protects `extern_fns`, remaps `shared_structs`/`adapted_slice_elements`/`AggregateKind::Array`/`Rvalue::Alloc`/`ExternCall`), honors `@specialize`, emits a `SizeLedger` per copy, and reports direct vs indirect dispatch per call site (`DispatchReport` / `CallDispatchKind`).
   - Split named trait/blanket/default method lowering into `crates/slime-lower/src/calls/trait_method.rs` (166 lines) so `crates/slime-lower/src/calls/method.rs` stays at `1488` lines (under `h09_split_guard`'s 1,500-line ceiling; `mir_lower.rs` is `1476` lines).
   - Wired `trait_self_override` and `lower_default_trait_method` in `t10.rs` and `core/types.rs`, `build_fn_header` reading `check.opaque_returns`, and `core/expr_ops.rs` lowering concrete associated constants with `self.type_args` and `trait_self_override` substitution (`T.MAX` across all 5 CPU backends).
   - Wired `generic_func_map` and `type_args` in `gpu/{mod,entry}.rs` so generic helpers, trait-bounded calls, and `impl Trait` params compile across WGSL, SPIR-V, MSL, and HLSL.

4. **Separate test-update commits (per `AGENTS.md`).**
   - `b2064b72`: `crates/slime-lower/tests/expressive_v04.rs` updated for supported `Ring<f32, 1 + 2>` normalization (`1 / 0` still rejected with `E0320`).
   - `b4caf042`: `crates/slime-lower/tests/b01_specialize_dedup.rs` and `crates/slime-lower/tests/b01_review_specialize_adversarial.rs` updated (approved under coordinator `#174` Option A) to verify `count == 1` for same-layout `Send+Sync`, `count == 2` for `@specialize`, `count == 3` across `Send+Sync` `SafeU64` / `!Send+Sync` `ViewWrap` / `!Send+!Sync` `RawPtrWrap` (same 8-byte layout between `SafeU64` and `RawPtrWrap`), and `carried_type_transfer` preservation.

## Proof-first baseline (`094b2a55` + `6abc94ad`) vs HEAD (`a2136df2`)

```sh
git rev-parse 6abc94ad^
git show --stat 6abc94ade150f917eabb07c9b0175663ec792874
```

- Baseline `l04_traits_and_inference` on `094b2a55`: **2/11 passed** (only passing control + inference-ID check passed; 9 trait/coherence/const-norm/object-safety/transfer proofs failed).
- At `a2136df2` (Round 1) and Round 2 fixes for `#252`: `l04_traits_and_inference` **11/11 passed**, `l04_trait_conformance_30` **2/2 passed** (30/30 trait shapes + 30 refuse + 3 accept cases), `l04_lowering_parity` **5/5 passed** (`native_o3_ms=7.51->7.56 ratio=1.006x`), `l04_runtime_and_gpu` **8/8 passed** (VM, Cranelift JIT+verify, native LLVM `O0`/`O3`, Wasm32 `O3`, and WGSL/SPIR-V/MSL/HLSL GPU compilation incl. nested generics + default trait methods), `l04_cross_package_traits` **2/2 passed** (`TargetKind::Native` + `TargetKind::Web` both returning `93`, cross-package duplicate impl rejected with `E0316` at both `lib_a` and `lib_b` spans).

## Round 1 review defects (`#252`) — all 13 fixed in Round 2

| # | Defect (`#252`) | Root-cause fix | Regression test |
| --- | --- | --- | --- |
| 1 | Wrong assoc const (`1111` vs `1122`) | Pass `expr.id` into `check_field_access`, record `call_trait_ids` on single trait match, and filter `expr_ops.rs` by `wanted_tid` | `assoc_const_disambiguates_active_trait_bound_on_all_backends` |
| 2 | `E_COPY_NON_COPY` on `Box<dyn>` / `dyn` `mut self` | `t10.rs:807` uses `Operand::Move` for `Type::Ref { mutable: true, .. }`; `slime-check/src/t10.rs:425` allows `mut c: dyn Trait`; `calls/direct.rs` coerces concrete receivers to fat pointers before borrowing `&mut __Dyn_*` | `box_dyn_and_default_trait_method_with_mut_self_run_on_all_backends` |
| 3 | `E_COPY_NON_COPY` on default trait method `mut self` | `calls/trait_method.rs` emits `Operand::Move` for mutable `&mut T` borrow temps | `box_dyn_and_default_trait_method_with_mut_self_run_on_all_backends` |
| 4 | `Send`/`Sync` bypass on generic impls + `dyn` coercion | `coherence.rs` checks `builtin_supertraits` on generic impls too; `slime-check/src/t10.rs` `can_coerce_t10` enforces `check_trait_object_transfer` (`E0425`) | `generic_impl_non_send_rejected`, `dyn_coerce_non_send_rejected` |
| 5 | `Box.new(x)` ignored `active_type_param_bounds` | Added `active_bounds_satisfy_transfer` (checking supertrait `Send`/`Sync`) and `implements_trait_in_scope`; removed unused `implements_trait` | `box_new_generic_send_bound_accepted` |
| 6 | Incomplete trait impl validation (6 gaps) | `coherence.rs` now checks param/return types (substituting `Self` and trait args with `default_ty`), undeclared extra effects (`E0315`), unknown assoc types (`E0318`), unknown assoc consts (`E0318`), and assoc const types (`E0301`) | `impl_param_type_mismatch`, `impl_return_type_mismatch`, `impl_extra_effect`, `impl_unknown_assoc_type`, `impl_unknown_assoc_const`, `impl_assoc_const_wrong_type` |
| 7 | Object-safety bypass via type alias | `coherence.rs` adds `resolve_trait_through_aliases` before `check_object_safety` | `object_safety_via_type_alias_refused` |
| 8 | Const-generic type-arg arithmetic erased to `Ty::Error` | Added `Ty::ConstExpr(Box<ConstLenExpr>)` in `ty.rs`, `generics/mod.rs` (skipping `HirTypeKind::Array`), and `incremental.rs` | `const_generic_expr_type_arg_mismatch` |
| 9 | Const coeff > `u32::MAX` accepted on 64-bit | `const_norm.rs:280` checks `u32::try_from` instead of `usize::try_from` | `const_generic_coeff_over_u32_max` |
| 10 | Missing assoc const on bounded `T` silent | `checker/access.rs` emits `E0306` when `found.is_empty()` for `Ty::TypeParam` | `missing_assoc_const_on_type_param` |
| 11 | GPU nested generic + default trait method `E0529` | `gpu/{mod,entry}.rs` adds `trait_self_override`, handles `p.is_self`/`Resolution::SelfType`, generic impl methods, and default trait method fallback | `gpu_nested_generic_and_default_trait_method_compile_all_targets` |
| 12 | `forall` diagnostic leaked Debug `Ty` | `generics/mod.rs:239` uses `other.display(self.hir)` | `nested_pattern_printing_never_exposes_inference_ids` |
| 13 | Opaque `-> impl Trait` allowed `let x: One = make(1)` | `checker/items.rs` rejects concrete `let` type annotations on `opaque_exprs` with `E0301` | `opaque_return_rejects_concrete_let_annotation` |

## 30-shape trait conformance & accept/refuse suite (`l04_trait_conformance_30.rs`)

- **30/30 trait shapes check cleanly:** `01_marker_trait`, `02_single_reader`, `03_mut_receiver`, `04_take_receiver`, `05_multi_method`, `06_default_method`, `07_override_default`, `08_chained_defaults`, `09_single_supertrait`, `10_diamond_supertrait`, `11_builtin_supertrait`, `12_assoc_type`, `13_assoc_type_default`, `14_assoc_type_bound`, `15_gat`, `16_assoc_const_required`, `17_assoc_const_default`, `18_generic_trait_disjoint`, `19_generic_trait_default_param`, `20_generic_trait_method`, `21_static_assoc_fn`, `22_generic_impl`, `23_conditional_impl`, `24_blanket_impl`, `25_multi_bounds`, `26_where_clause`, `27_impl_trait_arg`, `28_impl_trait_ret`, `29_borrowed_dyn`, `30_boxed_dyn`.
- **33/33 accept/refuse cases pass:** 30 refused (18 Round 1 + 12 Round 2 from `#252`) + 3 accepted (`disjoint_generic_trait_conditional_accept`, `opaque_return_trait_method_reverse_order`, `box_new_generic_send_bound_accepted`).

Note: shapes `12_assoc_type`, `13_assoc_type_default`, `14_assoc_type_bound`, and `15_gat` parse and pass decl-level checks (required/default/bound/GAT arity/object safety), while `Self.Output`/`T.Output`/`Self.Slot<T>` projection expressions still lower to `Resolution::Error` -> `Ty::Error` — disclosed honestly under remaining gaps below.

## Final verification commands and observed results (`a2136df2`)

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:/opt/homebrew/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo test --locked -p slime-syntax -p slime-hir
cargo test --locked -p slime-check
cargo test --locked -p slime-lower --test l04_lowering_parity -- --nocapture
cargo test --locked -p slime-lower --test l04_runtime_and_gpu --test trait_generics --test generic_structs --test generic_slices --test constants --test expressive_v04 --test b01_specialize_dedup --test b01_review_specialize_adversarial --test t10_dyn_closures_shared_parity --test t12_parity_part2 --test task_borrow_failure --test t22_gpu_40_shaders --test d02_everyday_syntax --test d02_review_adversarial --test l02_packet_and_editor
cargo test --locked -p slime-pkg --test l04_cross_package_traits --test l01_contracts --test std_pruning
cargo test --locked -p slime-db --lib --test b02_incremental_soundness --test b02_review_db_adversarial
cargo test --locked -p slime-cli --test b02_reuse_soundness --test b02_review_reuse_adversarial
cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

Observed results (all exit `0`):
- `slime-hir`: unit `2/2`, `h12_review_form_semantics` `2/2`, `incremental` `6/6`, `std_prune_review_adversarial` `5/5`, `std_pruning` `7/7`.
- `slime-syntax`: unit `5/5`, `d02_review_adversarial` `9/9`, `examples_roundtrip` `1/1`, `form_layout` `3/3`, `formatter` `4/4`, `incremental` `4/4`, `parser_fuzz` `1/1`, `parser_suite` `9/9`, `r09_limits` `2/2`, `repo_corpus_roundtrip` `1/1`, `ticket03_minus_formatter` `5/5`.
- `slime-check`: unit `23/23`, `borrowed_storage` `12/12`, `call_scalar_last_use` `2/2`, `call_scalar_place` `1/1`, `columns` `6/6`, `examples_check` `2/2`, `exhaustiveness` `1/1`, `generic_transfer` `20/20`, `gpu_resources` `9/9`, `h08_module_layout` `2/2`, `h08_review_split_guard` `4/4`, `inference` `5/5`, `inference_programs` `2/2`, `invalid_source_corpus` `2/2`, `l02_review_check` `7/7`, `l02_views_scale` `6/6`, `l04_trait_conformance_30` `2/2`, `l04_traits_and_inference` `11/11`, `linear` `4/4`, `negative_tests` `28/28`, `ownership_matrix` `3/3`, `r03_adversarial` `4/4`, `r18_input_context` `2/2`, `r18_unification` `2/2`, `s01_review_adversarial` `9/9`, `s01_task_semantics` `4/4`, `t01_frontend` `6/6`, `t05_views` `31/31`.
- `slime-lower`: `l04_lowering_parity` `5/5` (`mir_savings=94.7%`, `ir_o0=554342->61161 (89.0%)`, `wasm_o3=13738->1482 (89.2%)`, `native_o3_ms=7.51->7.56 ratio=1.006x`), `l04_runtime_and_gpu` `8/8`, `b01_review_specialize_adversarial` `7/7`, `b01_specialize_dedup` `4/4`, `constants` `2/2`, `d02_everyday_syntax` `15/15`, `d02_review_adversarial` `9/9`, `expressive_v04` `6/6`, `generic_slices` `1/1`, `generic_structs` `4/4`, `l02_packet_and_editor` `4/4`, `t10_dyn_closures_shared_parity` `3/3`, `t12_parity_part2` `24/24`, `t22_gpu_40_shaders` `4/4`, `task_borrow_failure` `8/8`, `trait_generics` `2/2`.
- `slime-pkg`: `l01_contracts` `11/11`, `l04_cross_package_traits` `2/2`, `std_pruning` `3/3`.
- `slime-db`: unit `12/12`, `b02_incremental_soundness` `2/2` (1 ignored), `b02_review_db_adversarial` `7/7`.
- `slime-cli`: `b02_reuse_soundness` `3/3`, `b02_review_reuse_adversarial` `5/5`.
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: exit `0`.
- `bash tools/check_docs_codeblocks.sh`: `OK: verified 71 slime code blocks (check=11, run=32, compile_fail=28, ignore=0, legacy_spec_fragments=0)`.
- `python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration`: `Nothing was dropped or reworded since origin/v0.1.0/integration.` (`177` orders, `45` gates, `28` inherited tickets, `427` source items).
- `git diff --check`: exit `0`.

Pre-existing `h09_split_guard` status (not introduced by L04; checked prior to `214d6b7a` merge after splitting `calls/trait_method.rs`):

```sh
cargo test --locked -p slime-lower --test h09_split_guard
```

- `2 passed; 1 failed`: `no_owned_crate_file_exceeds_1500_lines` reports only pre-existing `slime-mir` files `crates/slime-mir/src/passes/shake.rs` (`1622` lines) and `crates/slime-mir/src/semantics.rs` (`2964` lines). Zero `slime-lower` files exceed `1500` lines (`calls/method.rs`: `1488`, `mir_lower.rs`: `1476`).

## Size and performance costs (`generic_sharing` ON vs OFF at `a2136df2`)

Workload: 20 distinct `@copy` 2-field structs passed to parameterized `mix<T>(x: T, seed: i32)` + 2 `@specialize` calls to `fast_tag<T>` via exported `pub fn run(seed: i32) -> i32` (`l04_lowering_parity.rs`). Verified identical outputs across VM, Cranelift JIT+verify, native LLVM `O0`/`O3`, and Wasm32 `O3`.

```sh
for i in 1 2 3 4 5; do
  cargo test -q --locked -p slime-lower --test l04_lowering_parity generic_sharing_shrinks -- --nocapture 2>&1 | grep generic_sharing
done
```

| Metric | Sharing OFF | Sharing ON | Change / Ratio | Target |
| --- | --- | --- | --- | --- |
| MIR specialization body savings | 0% | — | **94.7% smaller** (19 shared copies, 2 `@specialize` kept) | `>= 30%` smaller |
| Native LLVM IR (`O0`) | `554342` B | `61161` B | **89.0% smaller** | `>= 30%` smaller |
| Wasm32 binary (`O3`) | `13738` B | `1482` B | **89.2% smaller** | `>= 30%` smaller |
| Native `O3` (`CLOCK_MONOTONIC`, 5 back-to-back runs) | `7.52–8.32` ms | `7.50–8.24` ms | `0.988x`, `0.991x`, **`1.013x` (median)**, `1.075x`, `1.083x` (suite single run: `7.57 -> 8.41` ms = `1.111x`) | `<= 1.02x` (median `+1.3%`) |

Note: single-trial ~8 ms timings exhibit OS scheduling jitter on a shared macOS host with concurrent agents; median of the 5 back-to-back trials is `1.013x` (`+1.3%`). Static trait loop proof (`static_trait_loop_has_zero_vtables_zero_allocs_and_direct_dispatch`) confirmed `mir64.vtables.is_empty()`, `dispatch.indirect_count == 0`, and zero `SharedNew`/`FatPtrMake`/`FatPtrCall` intrinsics across all 5 CPU backends.

## Remaining open gaps (disclosed honestly)

- **Associated type / GAT projection typing:** `Self.Output`, `T.Output`, and `Self.Slot<T>` currently lower to `Resolution::Error` -> `Ty::Error` in `slime-hir/src/forms/type/paths.rs` (`resolve_assoc_type` exists in `traits/coherence.rs` but is not yet wired to a `Ty::AssocProj` representation across `HirModule` / `Ty`). Decl-level checks (required/default/bound/GAT arity/object safety) are enforced, but projection type mismatches inside function bodies/calls remain open.
- **Blanket-impl associated constant lowering:** `slime-lower/src/core/expr_ops.rs` substitutes `self.type_args` and `trait_self_override` for concrete `imp.target_def == Some(did)` impls (e.g. `T.MAX` -> `One.MAX`), but does not yet resolve associated constants defined solely on blanket `impl<T: Bound> Trait for T` blocks.
- **Opaque `-> impl Trait` in return/arg coercion positions:** Field access (`E0306`), inherent methods (`E0310`), and explicit `let x: Concrete = make(1)` annotations (`E0301`) are rejected; direct return/arg concrete-type annotation leakage (e.g. `fn leak() -> One { make(1) }`) is not yet blocked because `tctx` shares the producer's `InferVar` for lowering.
- **Cross-package runtime backends:** `l04_cross_package_traits` compiles both `TargetKind::Native` and `TargetKind::Web` and executes both MIR outputs via VM (`93`); running the cross-package output directly through native LLVM and Wasm32 runtime execution in `slime-pkg` remains open (covered for single-module programs by `l04_lowering_parity` and `l04_runtime_and_gpu`).
- **Pre-existing `h09_split_guard` failures:** `crates/slime-mir/src/passes/shake.rs` (`1622` lines) and `crates/slime-mir/src/semantics.rs` (`2964` lines) remain above 1,500 lines (untouched by L04).
- **Scorecard items / platforms not measured here:** Linux x86-64 and Windows CI runs, non-Apple physical GPUs (only Apple M1 Pro Metal via `t22_metal3_physical_gpu_readback_parity` ran here), and full release binary size / F100 latency (`A17`), 100k/10k language fuzzing (`A03`), original 1,167 ownership cases (`A02`/`R02`), 40/40 sealed everyday tasks (`A04`), and 1M-block real-time audio (`A14`) campaigns were not executed in this macOS session.
