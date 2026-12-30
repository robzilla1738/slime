# `formal/ownership` — Machine-checked Slime ownership proofs (C02)

Lean 4.33.1 formalization of Slime's ownership, borrowing, table, closure, linearity,
and scoped-task concurrency rules, together with a native checker binary extracted
directly from the proved Lean functions.

Zero external Lean packages (`lake-manifest.json` has `packages: []`).
Zero `sorry`, `admit`, custom axioms, `opaque`, `noncomputable`, `unsafe`, `partial`,
`native_decide`, `implemented_by`, `extern`, `ofReduceBool`, `trustCompiler`,
`sorryAx`, `panic!`, `unreachable!`, `elab`, `macro`, `run_cmd`, `meta`, or `set_option`.

## Modules

| File | Lines | Public / Private Theorems | What it proves |
| --- | ---: | ---: | --- |
| `Ownership/Places.lean` | 1,062 | 38 / 1 | `StaticProj` / `pathsOverlap` soundness (`concrete_overlap_implies_pathsOverlap`), `BorrowRange` overlap & `composeBorrowRange_sound`, `colFieldsOverlap` symmetry, `MoveState` lattice & exact equivalence with L02's 2-bit bitplane (`bitplaneJoin_matches_moveState_join`, `ownsMask_matches_simple`), partial-move live/diff drop exactness (`collectLiveDropPlaces_covers_exact`, `collectMovedDiffDrops_exact`). |
| `Ownership/Tables.lean` | 415 | 13 / 0 | Generational `table<T>` + `IdHandle`: `TableInv`, `tableInv_empty`, `tableInsertIntoSlot_preserves_inv`, `tableGet_ok_sound`, `get_wrong_table_traps`, `get_stale_gen_traps`, `get_dead_slot_traps`, `remove_then_reinsert_old_id_traps` (ABA prevention via `removeSlotMeta` + `tableInsertIntoSlot`), `exhausted_remove_retires`, `retired_slot_never_reallocated`, `pairMut_same_id_traps`, `pairMut_distinct_disjoint_dense`, `distinct_live_handles_disjoint_dense`, `table_remove_blocked_by_view_loan`. |
| `Ownership/Concurrency.lean` | 449 | 20 / 0 | `Send`/`Sync` transfer rules (`send_implies_sync`, `Chan<T>` rejects borrowed views even inside `Option`/`Tuple`/`Struct`/`Enum`), `accessesConflict_symm`, `allTasksDisjoint_implies_footprintsDisjoint`, `schedule_race_free`, and `checked_tasks_race_free` across arbitrary interleaving schedules `sched : List Nat`. |
| `Ownership/Safety.lean` | 3,002 | 47 / 23 | 17-statement operational semantics + static checker with `AccessKey` epochs (`path`, `range`, `colFields`), stored-view borrower transfer on move, local & param `writeDerefOut` (`none` = `&mut` out-param escape check, `some slot` = local slot loan propagation), `SimRel` preservation (`checkStmt_safe`, `checkProgram_safe`, `checkProgram_no_double_free`, `checkIf_safe`, `checkWhile_safe`, non-vacuous `LoopRel` / `example_while_writeOwner_safe` / `concrete_while_writeOwner_all_k` for all `k : Nat`, `checkScopeExit_no_unconsumed_linear`), explicit exclusivity/no-UAF/escape theorems, plus 27 positive/negative controls covering E05, L02, `@linear`, local/param `writeDerefOut`, and `FnOnce`. |
| `Ownership/CoreSlimeCheck.lean` | 1,079 | 10 / 0 | Faithful pure Lean 4 implementation of `formal/semantics/core_check.py` (unique binding IDs `bid : Nat`, call-borrow aliasing, shadowed `from`-view returns, path-insensitive `ifE` moves/loans, `producesOwned`, `C0100`–`C0402` signature & ownership-form checks, R2/R3/R4/R5/R7) plus 10 proved theorems (incl. Round 2 blind adversarial regressions). |
| `Main.lean` | 477 | 0 / 0 | Fuel-bounded S-expression parser (fuel derived from token count) and extracted native CLI (`slime-ownership-checker`) calling the proved functions directly (`self-test`, `core <file>`, `core-batch`, `stmt-batch` with unbounded variable-ID linearity tracking via `stmtVars`). |

Total: **128 public theorems + 24 private theorems** across `6,007` lines of Lean proof code (`477` lines in `Main.lean`).

## Commands

Run the fail-closed verification gate (never installs or downloads anything; pass
`LEAN_BIN` if Lean 4.33.1 is not on `PATH` or under `~/.elan/toolchains`):

```bash
LEAN_BIN=/path/to/lean-4.33.1/bin bash formal/ownership/verify.sh
```

What `verify.sh` checks:
1. Comment-stripped broadened escape-hatch scan across all 8 `.lean` files (including `lakefile.lean`).
2. `lake clean && lake build Ownership slime-ownership-checker` (zero errors, zero warnings).
3. `leanchecker Ownership` independent kernel replay (when available in the Lean toolchain).
4. Dynamic `#print axioms` audit over every public `theorem`/`lemma` in `Ownership/*.lean`.
5. `slime-ownership-checker self-test` (20/20 checks).
6. 4 Lean mutation controls (`mutant_no_store_loan`, `mutant_no_write_conflict`,
   `mutant_no_move_loan`, `mutant_allow_linear_drop`) confirming the guards are load-bearing.
7. Real in-temp-copy kernel proof-mutation check (removing `noLoanOnRegion` from
   `Safety.checkStmt.drop` fails to type-check `Ownership/Safety.lean`).

Run the differential corpus comparison harness against H03 (`formal/semantics/`,
including exact diagnostic code-set comparison on all 27 reject fixtures) and E05
(`experiments/v010/e05/`):

```bash
python3 formal/ownership/compare_corpus.py --generated 100000 --workers 8 --chunk 5000
```

Pass `--slime target/release/slime` to also run `slime check` (check-only, never executing
unsafe fixtures) on the 90 E05 `.slime` files.

## Known gaps & honest disclosures

- **Core Slime vs live `slime-mir` at 10M scale:** The 10M accept + 10M reject differential
  run compares `slime-ownership-checker` against H03's reference checker
  (`formal/semantics/core_check.py`), covering 7 accept families and 19 planted reject tags.
  It does **not** run 10M programs through the live Rust `slime-mir` checker (which parses
  `.slime`, not `.core`). A34's "real compiler at 10M" bar remains open.
- **`CoreSlimeCheck` soundness link:** `CoreSlimeCheck.lean` is checked differentially
  against `core_check.py` (including exact diagnostic codes on H03's 27 reject fixtures and
  17 blind adversarial cases); it is not yet linked by a Lean soundness theorem directly to
  `formal/semantics/lean/Eval.lean`.
- **CI integration:** `.github/workflows/ci.yml` was not modified by C02 (outside C02's
  claimed write set). Wiring `bash formal/ownership/verify.sh` into CI with a pinned Lean
  4.33.1 toolchain remains open.
- **Loop invariant scope (`Safety.lean`):** `checkWhile_safe` requires strict state
  equality `inv = inv`; `LoopRel` / `example_while_writeOwner_safe` /
  `concrete_while_writeOwner_all_k` generalize to epoch-bumping loops (`writeOwner` across
  all `k : Nat`), but loops that allocate, move, drop owners, store views, or consume
  `FnOnce` inside the body are not yet covered by `LoopRel`.
- **Child mutable reborrow writes (`Safety.lean`):** `checkStmt` currently rejects
  `writeView` on a child mutable reborrow (`borrowFromView`) because its frozen parent's
  loan is still active on the same key (sound/conservative; never admits an unsafe
  program).
- **`tableRemove_preserves_inv` (`Tables.lean`):** `tableInsertIntoSlot_preserves_inv` is
  proved, while full `TableInv` preservation through `tableRemove`'s `foldl`/`idxOf?`
  reindexing is not yet proved. `table_remove_blocked_by_view_loan` models the guard flag
  directly (see `Safety.checkTableRemove_no_loan_on_region` for the static loan-list proof),
  and `remove_then_reinsert_old_id_traps` models `tableRemove`'s `removeSlotMeta` update
  on `oldHandle.slot` directly.
- **E05 loop flattening (`compare_corpus.py`):** `translate_e05_to_stmts` flattens `loop`
  bodies once into straight-line `Safety.Stmt` commands.
- **Unified Core Slime ↔ S01 concurrency semantics:** `CoreSlimeCheck.lean` covers H03's
  R7 task rules, while `Concurrency.lean` separately proves data-race freedom across
  arbitrary interleavings `sched : List Nat` and `Send`/`Sync` channel rules
  (`E0425`/`E0421`); the two ASTs are not yet fused into a single theorem.
- **Inherited L02 compiler limits:** `u64` >64-param return-loan mask (soundly rejects
  `>=64` with `E_BORROW_ESCAPE`), HIR view/loan pass still retained alongside MIR,
  `BorrowRange::overlaps` empty check `a == b` (inverted `a > b` also empty), conservative
  `compose_borrow_range` non-constant parent start fallback, and `access.rs:45`
  `Vec`/`Map`/`Set` closure-param note.
