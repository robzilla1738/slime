# G02 Evidence · Turn ownership into layout intelligence

## Metadata

- **Order:** `G02` · Turn ownership into layout intelligence (`docs/v0.1.0/work/G02.md`)
- **Branch:** `v0.1.0/work/G02-turn-ownership-into-layout-intelligence`
- **Base (`origin/v0.1.0/integration` at claim):** `bd81434139cba0a2a6d3bd159d1700ef19d5760f`
- **Merged `origin/v0.1.0/integration` (PR #86, Round 1 base):** `03bd65e1c133f176158508e2a5a7609de8100ef7`
- **Proof-first failing commit:** `b95b8552` (`b95b855235d784bab154c2b7e5371a20cac3d1e8`)
- **Implementation commit:** `29c40b4d` (`29c40b4d5fa479bad3b52b0a495d52a541af2199`)
- **Round 1 merge commit:** `be96aa72` (`be96aa7212ad0cb6b1ddc0ed1dc807b97d9b10b0`)
- **Cleanup / clippy / line-ceiling commit:** `31b5d358` (`31b5d358d46ed908bece2ab6003a1f60876d87b9`)
- **Self-audit soundness fix (Round 1 code):** `bba1f948` (`bba1f9487ca0697dd1959a7b82564378e8c32933`)
- **Round 1 submitted commit:** `5ec4e28d` (`5ec4e28d069268312837c7f1fdd6dbfe28bb23d8`)
- **Round 2 review fixes commit:** `52831127` (`52831127` on `v0.1.0/work/G02-turn-ownership-into-layout-intelligence`)
- **Round 2 merge with `origin/v0.1.0/integration` (`4e25d22d`, incl. G04, G05, L13):** `f2c45d6b` (`f2c45d6b9dbcfadd666c6fca2602c9830b293a13`)
- **Host / OS:** `Darwin 27.3.0 arm64` (`macOS 27.3.1`)
- **Toolchain:**
  - `rustc 1.100.1 (20ddd0171 2026-11-25)`
  - `cargo 1.100.1 (3acc79c0c 2026-11-05)`
  - `Homebrew clang version 23.1.8`
  - `Homebrew LLD 23.1.8`
  - `node v26.15.1`
  - `Python 3.15.3`
- **Build environment:** `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2`

Note on source landmarks: `G02.md` cited `crates/slime-llvm/src/columns.rs` and `crates/slime-llvm/src/table_retain.rs`; on this snapshot those files live at `crates/slime-llvm/src/runtime/columns.rs` and `crates/slime-llvm/src/runtime/table_retain.rs`.

## Summary of Changes

1. **Shared Layout Descriptors, Padding Checks, and Observability Gates (`crates/slime-mir/src/layout.rs`, 1,012 lines)**
   - Added `checked_align_up` and replaced `Enum` payload `saturating_add` with `checked_add` so `u32` overflow returns `None` instead of panicking.
   - Added `StorageLayoutKind` (`Row`, `Column`, `Tiled`, `StableIndex`), `LayoutVisibility` (`Private`, `ExternalAbi`), `PaddingRegion`, `FieldDescriptor`, `LayoutDescriptor` (FNV-1a canonical digest, tile bytes, `StableIndex` metadata 16 B/slot + 4 B/row `d2s`, steady vs saved upload bytes), `LayoutDiagnostic` (`E_LAYOUT_PADDING_DIFF`, `E_LAYOUT_OBSERVABLE`, `E_LAYOUT_LOST_UPDATE`, `E_LAYOUT_UNUSED_UPLOAD`, `E_LAYOUT_STALE_ID`, `E_LAYOUT_INVALID`), `LayoutObservability`, `describe_layout`, `describe_table_layout`, `check_external_layout_stability`, `validate_private_rep_change`, and `derive_layout_observability`.
   - Re-exported all new APIs and `layout_facts` from `crates/slime-mir/src/lib.rs` (121 lines).

2. **Field Usage Pruning, Nonalias Facts, Range Facts, and Stable Slot Checks (`crates/slime-mir/src/layout_facts.rs`, 1,002 lines)**
   - Added `FieldUsage`, `FieldUsageSummary` (`cold_unused_fields`, `dirty_fields`, `touched_fields`, `validate_dirty_plan`, `validate_upload_plan`), `analyze_field_usage`, `NonaliasKind`, `NonaliasFact`, `derive_nonalias_facts`, `derive_graph_nonalias_facts`, `RangeOrigin`, `RangeFact`, `derive_range_facts`, `derive_tiled_range_facts`, `derive_stable_index_range_facts`, `LayoutFacts`, `derive_layout_facts`, and `check_stable_slot`.
   - Self-audit fix in `bba1f948`: extended `analyze_field_usage` to scan operands (`additional`, `handle`, `handle_a`, `handle_b`, `dense_index`, `index`, `value`, `extra_args`) and `dst` places on all `Table*`/`Columns*` statements, and scoped `cond_bounds` per basic block in `derive_range_facts` with invalidation on assignment, `Swap`, `StorageLive`/`StorageDead`, and `Table*`/`Columns*`/`CapabilityCall` destinations (plus skipping unsatisfiable unsigned `< 0` bounds).

3. **Compute Graph Layout & G01 Disclosed Tail-Call Fix**
   - `crates/slime-mir/src/graph/mod.rs` (647 lines): added `BufferLayoutKind::StableIndex` and `BufferLayoutKind::to_storage_layout_kind()`.
   - `crates/slime-mir/src/graph/validate.rs` (1,281 lines): validates positive `Tiled` dimensions on buffers and nodes and rejects `StableIndex` on `Scalar` and `RenderTarget` (`E_GRAPH_SHAPE`).
   - `crates/slime-lower/src/compute_graph.rs` (739 lines): `lower_pipeline_block` returns `Option<BufferHandle>`, fixing `lower_explicit_pipeline` so direct tail calls like `reduce(m)` populate `final_outputs` (G01 disclosed minor).

4. **LLVM Backend ZST, Packed `TableGetMut`, and Cold-Column Pruning Fixes**
   - `crates/slime-llvm/src/ops/module.rs` (810 lines): added `Rvalue::TableGetMut { table, .. }` to `layouts.packed_tables` so `table<vec2>` / `vec3` / `vec4` keep packed vector columns instead of flattening to scalar `f32` columns.
   - `crates/slime-llvm/src/runtime/columns.rs` (1,433 lines): fixed `col_meta_for` to preserve zero byte size (`sz as u64` rather than `sz.max(1)`), skipped ZST columns and null `%cols` loads in `emit_columns_retain_mut`, omitted `noalias` on ZST null params, skipped ZST columns in `build_bitmask_compactor_fn` / `scatter_hdr` / `copy_one` / `copy_run` / `emit_alternating_compaction`, gated `alternating_loop` on having at least one non-zero column, and used `slime_mir::analyze_field_usage` to skip loading untouched cold columns during `eval_hdr` (`dst.is_none()`), guarded defensively by `!touched && !dirty` in `bba1f948`.
   - `crates/slime-llvm/src/runtime/table_retain.rs` (1,482 lines): added `col_sizes` to `RowLayout`, skipped null `%cols` when all columns are ZST, and skipped ZST columns in row load / dirty store / compacted row store helpers.

## Failing Controls (Proof-First Commit `b95b8552`) vs Passing Results

All three proof suites were executed on the base compiler before commit `29c40b4d`:

```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-llvm --test g02_proof_bugs
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-mir --test g02_proof_layout
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-lower --test g02_proof_pipeline_tail
```

| Test file | Control (before) | Failing proof (before) | Observed failure on base | After fix |
| --- | --- | --- | --- | --- |
| `crates/slime-llvm/tests/g02_proof_bugs.rs` | `control_plain_columns_and_scalar_table_get_mut_are_clean` **ok** | `columns_retain_with_zst_field_must_not_touch_null_column_or_memmove_null`, `table_retain_with_zst_field_must_not_load_or_store_null_column`, `table_get_mut_on_vec2_must_keep_packed_vec2_column_layout` **FAILED** (1 passed; 3 failed) | All-ZST `columns_retain_mut` loaded null column ptr; `table_retain` GEP/loaded `{}` null column; `table<vec2>` with `TableGetMut` allocated two flattened 4 B `f32` columns instead of one packed `[2 x float]` column | **4 passed; 0 failed** |
| `crates/slime-mir/tests/g02_proof_layout.rs` | `control_normal_enum_layout_computes_size_and_align` **ok** | `enum_payload_u32_overflow_must_return_none` **FAILED** (1 passed; 1 failed) | Panicked at `crates/slime-mir/src/types.rs:423:9: attempt to add with overflow` | **2 passed; 0 failed** |
| `crates/slime-lower/tests/g02_proof_pipeline_tail.rs` | `control_bound_tail_marks_final_output` **ok** | `direct_tail_call_marks_final_output` **FAILED** (1 passed; 1 failed) | `direct tail call reduce(m) must mark final_outputs: {}` | **2 passed; 0 failed** |

## Verification Commands & Observed Results

### Post-self-audit verification on final code (`bba1f948`)

```bash
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo test --locked -p slime-mir --test g02_layout_intelligence --test g02_proof_layout
cargo test --locked -p slime-llvm --test g02_proof_bugs --test g02_row_model_parity --test codegen_opt --test l11_alloc_and_zst --test l11_review_alloc_adversarial
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo build --locked --release -p slime-cli
```

Observed results:

- `slime-mir --test g02_layout_intelligence`: **5 passed; 0 failed** (0.00s) — covers shared descriptors (`Row`/`Column`/`Tiled`/`StableIndex` + zero tile rejection), external layout stability & silent padding/reorder/narrowing diffs (`E_LAYOUT_PADDING_DIFF`), unobserved private rep change + all four observability blockers (`Borrow` address, `pub` ABI, `ColumnsGetAt` ordering, `Handle` identity), cold unused field zero steady upload + lost-update (`E_LAYOUT_LOST_UPDATE`) + unused-upload (`E_LAYOUT_UNUSED_UPLOAD`) + `ColumnsPush` operand read regression, conservative nonalias & range facts + reassigned-`idx` `AssertGuard` invalidation regression + tiled tail ranges + `check_stable_slot` (`E_LAYOUT_STALE_ID`) + graph layout validation.
- `slime-mir --test g02_proof_layout`: **2 passed; 0 failed** (0.00s).
- `slime-llvm --test g02_proof_bugs`: **4 passed; 0 failed** (0.09s).
- `slime-llvm --test g02_row_model_parity`: **3 passed; 0 failed** (1.16s).
- `slime-llvm --test codegen_opt`: **12 passed; 0 failed** (0.66s).
- `slime-llvm --test l11_alloc_and_zst`: **6 passed; 0 failed** (0.49s).
- `slime-llvm --test l11_review_alloc_adversarial`: **3 passed; 0 failed** (0.04s).
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **PASS** (0 errors, 0 warnings).
- `cargo build --locked --release -p slime-cli`: **PASS** (1m 59s; harmless macOS `rust-objcopy` `@rpath/libLLVM.dylib` warning printed during build).

### Additional suites run before `bba1f948` (unchanged files outside `layout_facts.rs` and `columns.rs:838`)

```bash
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo test --locked -p slime-mir
cargo test --locked -p slime-llvm --lib
cargo test --locked -p slime-llvm --test differential
cargo test --locked -p slime-lower --test g02_proof_pipeline_tail --test g01_compute_graph --test g01_round2_regressions --test g01_review_graph_adversarial
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check origin/v0.1.0/integration
```

Observed results:

- `slime-mir` (full crate suite on `29c40b4d`/`be96aa72`): all targets **ok** (`lib` 18, `b01_review_shake_adversarial` 2, `b01_shake_reachability` 5, `g02_layout_intelligence` 5, `g02_proof_layout` 2, `l01_contracts` 4, `l01_review` 5, `l02_mir_borrow` 12, `l02_place_model` 2, `l02_review_mir` 18, `l06_review_effects_mir` 4, `l06_suspension_proof` 4, `l11_review_ownership_costs_adversarial` 2, `passes` 18, `r04_edge_alloc` 1, `r04_sparse_cfg` 1, `r18_ownership_order` 2, `review_l07_verify_adversarial` 4, `review_v01_op_table_adversarial` 5, `semantics_matrix` 2, `v01_op_table` 7).
- `slime-llvm --lib`: **24 passed; 0 failed**.
- `slime-llvm --test differential`: **15 passed; 0 failed** (2.00s).
- `slime-lower --test g02_proof_pipeline_tail`: **2 passed; 0 failed** (0.00s).
- `slime-lower --test g01_compute_graph`: **2 passed; 0 failed** (0.01s).
- `slime-lower --test g01_round2_regressions`: **4 passed; 0 failed** (0.15s).
- `slime-lower --test g01_review_graph_adversarial`: **7 passed; 0 failed** (0.01s).
- `bash tools/check_docs_codeblocks.sh`: **OK: verified 94 slime code blocks (check=11, run=46, compile_fail=37, ignore=0, legacy_spec_fragments=0)** (re-run after adding this evidence file; see final gate check below).
- `python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration`: **OK**.
- `git diff --check origin/v0.1.0/integration`: **clean**.

## Paired Release Performance & Size Guard (`--max-growth-pct 2`, Equal 45-Char Paths)

Compared detached base `03bd65e1` (`../slime-base-G02`, path length 45) against final tested HEAD `bba1f948` (`../slime-v100-G02`, path length 45), zero `SLIME_PERF_OVERRIDE`:

```bash
# In ../slime-base-G02 (03bd65e1)
cargo build --locked --release -p slime-cli
python3 tools/ci_perf_guard.py --slime target/release/slime --out g02_base_perf.json

# In ../slime-v100-G02 (bba1f948)
cargo build --locked --release -p slime-cli
python3 tools/ci_perf_guard.py --slime target/release/slime --baseline g02_base_perf.json --out g02_head_perf_v2.json --max-growth-pct 2
```

Result: **`ci_perf_guard: OK`** (strict 2% ceiling, compiler growth well below 1%).

| Metric | Base `03bd65e1` | Head `bba1f948` | Delta | % Delta |
| --- | ---: | ---: | ---: | ---: |
| `compiler_bytes` | 31,654,600 | 31,655,560 | +960 B | +0.0030% |
| `hello.binary_bytes` | 33,528 | 33,528 | 0 B | +0.0000% |
| `hello.cache_bytes` | 0 | 0 | 0 B | n/a |
| `dispatch.binary_bytes` | 138,712 | 138,712 | 0 B | +0.0000% |
| `dispatch.cache_bytes` | 29,033 | 29,033 | 0 B | +0.0000% |
| `shop.binary_bytes` | 172,312 | 172,312 | 0 B | +0.0000% |
| `shop.cache_bytes` | 45,055 | 45,057 | +2 B | +0.0044% |
| `order_service.binary_bytes` | 290,072 | 290,072 | 0 B | +0.0000% |
| `order_service.cache_bytes` | 158,364 | 158,364 | 0 B | +0.0000% |
| `hello.check_ms` | 6.33 | 5.37 | -0.96 ms | -15.17% |
| `hello.release_build_ms` | 634.48 | 293.82 | -340.66 ms | -53.69% |
| `dispatch.check_ms` | 22.08 | 13.60 | -8.48 ms | -38.41% |
| `dispatch.release_build_ms` | 2,064.23 | 864.49 | -1,199.74 ms | -58.12% |
| `shop.check_ms` | 17.48 | 15.67 | -1.81 ms | -10.35% |
| `shop.release_build_ms` | 983.94 | 895.88 | -88.06 ms | -8.95% |
| `order_service.check_ms` | 29.32 | 25.98 | -3.34 ms | -11.39% |
| `order_service.release_build_ms` | 1,926.94 | 1,750.71 | -176.23 ms | -9.15% |

Timing note: `check_ms` and `release_build_ms` drops reflect cold/host load variance during sequential single-shot builds (not a claimed 2x speedup from G02). Byte metrics (`compiler_bytes`, `binary_bytes`, `cache_bytes`) are deterministic on this host.

## Round 2 Review Fixes (`52831127`, merged with `4e25d22d` at `f2c45d6b`)

All 7 verified defects from Round 1 review (`5ec4e28d`, PR #94) are fixed and covered by `round1_review_regressions_are_all_enforced` in `crates/slime-mir/tests/g02_layout_intelligence.rs` (6/6 passing):

1. **Field type hashing & external stability (`crates/slime-mir/src/layout.rs`):** Added exhaustive recursive `hash_type` (covering `elem_ty`, nested structs/enums/tuples/arrays/tables/columns, `narrow_fields` widths, and all `Type` variants) inside `compute_descriptor_digest` and added `ef.ty != af.ty` comparison to `check_external_layout_stability`.
2. **Nested struct / tuple / array internal padding (`crates/slime-mir/src/layout.rs`):** Added recursive `collect_nested_padding` tracking internal and trailing padding regions across nested structs, tuples, and arrays (respecting `Std140` array stride alignment and `narrow_fields`), and including nested structure in the descriptor digest.
3. **`StorageLayoutKind::Column { flattened_vecs: true }` (`crates/slime-mir/src/layout.rs`):** Added `expand_column_lanes` expanding `Vec2`/`Vec3`/`Vec4` fields into `.x/.y/.z/.w` scalar `Type::F32` lanes (preserving parent field liveness metadata while validating `FieldUsageSummary` against unflattened `raw_cols`).
4. **Contiguous `Row`/`Tiled` upload byte accounting (`crates/slime-mir/src/layout.rs`):** Contiguous `Row` and `Tiled` descriptors now report `steady_upload_bytes_per_row == row_bytes` and `saved_upload_bytes_per_row == 0` whenever any field is live (saving `row_bytes` only when every field is cold unused). Per-field pruning savings apply to SoA (`Column` / `StableIndex`) layouts.
5. **Observability gaps (`crates/slime-mir/src/layout.rs`):**
   - `place_matches_target` now checks the base local and every projection prefix (catching field borrows like `&mut r.x` and ref args passed to calls).
   - Added `Statement::ColumnsSetAt`, `Statement::TableSetAt`, and `Statement::ColumnsPop` to ordering observation.
   - `type_mentions` resolves `Type::Handle(tid)` even when `elem_type_id == None`.
   - Hardened `extern_c` function signatures and direct `Terminator::Call` to `extern_c` / `MirIntrinsic::ExternCall` functions.
6. **`derive_nonalias_facts` soundness (`crates/slime-mir/src/layout_facts.rs`):** Replaced `fn_escapes_local` with `escaped_or_aliased_locals` (marking both source and destination on `Use`/`Cast` aliases of `Ref`/`Columns`/`Table` locals, `Swap`, `Borrow`/`BufferView`/`FreezeBuffer`, `CapabilityCall`, and calls that may reach externs) and replaced `has_extern_call` with transitive `fn_may_call_extern` / `callee_may_be_extern` (treating indirect calls and unknown targets as potentially extern).
7. **`derive_range_facts` soundness (`crates/slime-mir/src/layout_facts.rs`):**
   - Tracks `mut_borrowed` and invalidates `cond_bounds` on mutable borrows and clears `cond_bounds` on any deref store or `CapabilityCall` (eliminating stale `AssertGuard` after `p = &mut i; *p = 999;`).
   - Emits `Constant`/`MaskBound`/`ModuloBound` only for single-assignment locals with zero mutable borrows (`is_immutable_ssa`), eliminating stale bounds after reassignment.
   - Checks array element type signedness for `NarrowField` on `Array<I32, N>` (yielding signed `[-128, 127]` for 8-bit `i32` arrays).
   - Added `pub valid_block: Option<BlockId>` to `RangeFact`: `AssertGuard` carries `Some(bb.id)`, `BranchGuard` is emitted only when `then_block` has a single predecessor and carries `Some(*then_block)`, and block-independent facts (`Constant`/`MaskBound`/`ModuloBound`/`NarrowField`/`TileLane`/`StableSlotInvariant`) carry `None`.

Note on Round 2 verification:

- `cargo test --locked -p slime-mir` (on `52831127` pre-clippy-cleanup, plus re-run of `g02_layout_intelligence` 6/6 and `g02_proof_layout` 2/2 after the 2 clippy fixes): all targets **ok**.
- `cargo test --locked -p slime-llvm --test g02_proof_bugs --test g02_row_model_parity --test codegen_opt --test l11_alloc_and_zst --test l11_review_alloc_adversarial`: **4/4, 3/3, 12/12, 6/6, 3/3 ok**.
- `cargo test --locked -p slime-lower --test g02_proof_pipeline_tail --test g01_compute_graph`: **2/2, 2/2 ok**.
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 errors, 0 warnings** (on final Round 2 code).
- Post-merge verification on `f2c45d6b` (`slime-mir` + `clippy` + `check_docs_codeblocks.sh` + `swarm.py verify --against origin/v0.1.0/integration` + `git diff --check`) is executed prior to resubmission.
- Paired `tools/ci_perf_guard.py` below was measured on `bba1f948` vs `03bd65e1`; Round 2 (`52831127`) changed only `slime-mir/src/layout.rs`, `slime-mir/src/layout_facts.rs`, and `slime-mir/tests/g02_layout_intelligence.rs` (zero LLVM/runtime/codegen path changes).

## File Line Counts (1,500-Line Guard)

Every G02-modified or added source file is under 1,500 lines:

- `crates/slime-mir/src/layout.rs`: 1,407 lines
- `crates/slime-mir/src/layout_facts.rs`: 1,143 lines
- `crates/slime-mir/src/lib.rs`: 121 lines
- `crates/slime-mir/src/graph/mod.rs`: 647 lines
- `crates/slime-mir/src/graph/validate.rs`: 1,281 lines
- `crates/slime-lower/src/compute_graph.rs`: 739 lines
- `crates/slime-llvm/src/runtime/columns.rs`: 1,433 lines
- `crates/slime-llvm/src/runtime/table_retain.rs`: 1,482 lines
- `crates/slime-llvm/src/ops/module.rs`: 810 lines

Pre-existing untouched files exceeding 1,500 lines (cause pre-existing `h09_split_guard` and `h10_split_layout` failures outside G02 scope):

- `h10_split_layout`: `crates/slime-llvm/src/runtime/tables.rs` (1,780 lines)
- `h09_split_guard`: `crates/slime-lower/src/calls/method.rs` (1,775 lines), `crates/slime-lower/src/t10.rs` (1,702 lines), `crates/slime-mir/src/passes/shake.rs` (1,666 lines), `crates/slime-mir/src/semantics.rs` (2,994 lines)

## Applicable Scorecard Rows (`docs/v0.1.0/SCORECARD.md`)

| Row | Relevance to G02 | Status in this order |
| --- | --- | --- |
| `A01` | Correctness (zero wrong results, unexpected traps, data loss) | Scoped pass: fixed ZST retain null derefs, `table<vec2>` `TableGetMut` layout corruption, `Enum` `u32` overflow panic, `lower_explicit_pipeline` tail output, and `layout_facts` operand/block-guard soundness; full workspace/endurance campaign remains downstream. |
| `A03` | Language conformance | Partial: `slime-mir`, `slime-llvm` differential (15/15), and G02 proofs pass; 100k/10k fuzz corpus not run here. |
| `A10` | Resident Dispatch (layout & zero unused steady upload) | Partial (model/IR level): cold unused column adds 0 steady upload bytes (`desc.fields[3].upload_bytes_per_row == 0`) and is omitted from `eval_hdr`; physical multi-vendor GPU 100,003-point latency campaign belongs to `G03`/`G07`/qualification. |
| `A11` | Placement | Not measured end-to-end here (depends on `G03`/`G07` routing); G02 supplies `StorageLayoutKind`, observability, nonalias, and range descriptors. |
| `A12` | Dispatch Live | Partial (`StableIndex` invariants, `check_stable_slot`, row-model parity); 1,048,579-point physical GPU frames remain downstream. |
| `A13` | Interactive applications | Not measured end-to-end here (downstream browser/UI qualification). |
| `A14` | Real-time audio | Not measured end-to-end here (downstream audio qualification). |
| `A15` | Small artifacts | Preserved on macOS ARM64 (`hello`, `dispatch`, `shop`, `order_service` binaries `+0 B` in `ci_perf_guard.py`); Linux 14,520 B importer recipe not re-run in this order. |
| `A19` | Rust and Blood | Not measured here (requires paired 30-block cross-host campaign). |
| `A33` | Kernels against Rust | Not measured here (requires 60-kernel campaign). |

## Remaining Risks & Honest Disclosures

1. **Test scope nuance in `crates/slime-llvm/tests/g02_row_model_parity.rs`:**
   - `row_model_matches_vm_and_native_llvm_and_rejects_stale_and_wrong_table_handles` checks deterministic insert / `remove_stable` / `swap_remove` / `compact_retain` / FIFO reuse / field-mutation FNV-1a checksum parity across `RowModel`, `Vm`, and native LLVM (`O2`), plus stale-handle trap parity (`TrapCode::StaleHandle`). Wrong-table-handle rejection is covered in `g02_layout_intelligence.rs` via `check_stable_slot` (`E_LAYOUT_STALE_ID`), not at VM/native runtime (handles are statically typed `Type::Handle(tid)` in MIR).
   - The 200-step randomized loop in `native_vec2_table_get_mut_does_not_corrupt_neighbor_and_zst_retain_executes` verifies `RowModel` invariants (bijectivity and stale-handle rejection) in Rust; it does not drive the 200 random steps through VM or native LLVM.
   - `native_all_zst_and_mixed_zst_columns_retain_execute_cleanly` checks that cold column `%c2` is omitted from `eval_hdr` IR, executes `columns<Mixed>` + `columns<Empty>` retain natively at `O2` and `O3` (`6`), and executes `table<Mixed>` + `table<Empty>` retain natively at `O2` (`6`).
2. **Pre-existing `Enum` ABI layout divergence (intentionally untouched):** `slime-mir/src/layout.rs` and `slime-cranelift/src/layout.rs` use natural alignment for `Enum` (`Option<i32>` = 8 B, align 4), whereas `slime-llvm/src/facts/layout.rs` intentionally emits `%enum.E* = type { i32, [1 x i64] }` (16 B, align 8). Changing the LLVM enum representation would break existing C ABI/tests; `check_external_layout_stability` catches any padding/offset/align drift with `E_LAYOUT_PADDING_DIFF`.
3. **Unrun environments & campaigns:** Linux x86-64 / Windows x86-64 execution, ASan/UBSan runs, multi-vendor physical GPUs, and full scorecard campaigns (`A03`, `A10`–`A14`, `A19`, `A33`) were not executed in this order.
4. **Pre-existing split-guard failures:** `h09_split_guard` and `h10_split_layout` fail solely on the five untouched pre-existing files listed above.
5. **Re-run note:** `docs/v0.1.0/evidence/orders/G02/README.md` is updated in the final Round 2 documentation commit after `f2c45d6b`; `check_docs_codeblocks.sh`, `swarm.py verify --against origin/v0.1.0/integration`, and `git diff --check` are re-run on that commit before resubmission.
6. **Optional non-blocking minor noted in Round 1 review:** `StorageLayoutKind::Column` and `StableIndex` still default to 64-bit `LayoutRule::Abi` (no `Wasm32Abi` selector yet); left unchanged to keep `StorageLayoutKind` enum shape compatible.
