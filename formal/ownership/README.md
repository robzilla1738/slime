# `formal/ownership` — Machine-checked Slime ownership proofs (C02)

Lean 4.33.1 formalization of Slime's ownership, borrowing, table, closure, linearity,
and scoped-task concurrency rules, together with a native checker binary extracted
directly from the proved Lean functions.

Zero external Lean packages (`lake-manifest.json` has `packages: []`).
Zero `sorry`, `admit`, custom axioms, `unsafe`, `partial`, `native_decide`,
`implemented_by`, `extern`, `sorryAx`, `panic!`, or `unreachable!`.

## Modules

| File | Lines | Public / Private Theorems | What it proves |
| --- | ---: | ---: | --- |
| `Ownership/Places.lean` | 1,062 | 38 / 1 | `StaticProj` / `pathsOverlap` soundness (`concrete_overlap_implies_pathsOverlap`), `BorrowRange` overlap & `composeBorrowRange_sound`, `colFieldsOverlap` symmetry, `MoveState` lattice & exact equivalence with L02's 2-bit bitplane (`bitplaneJoin_matches_moveState_join`, `ownsMask_matches_simple`), partial-move live/diff drop exactness (`collectLiveDropPlaces_covers_exact`, `collectMovedDiffDrops_exact`). |
| `Ownership/Tables.lean` | 412 | 13 / 0 | Generational `table<T>` + `IdHandle`: `TableInv`, `tableInv_empty`, `tableInsertIntoSlot_preserves_inv`, `tableGet_ok_sound`, `get_wrong_table_traps`, `get_stale_gen_traps`, `get_dead_slot_traps`, `remove_then_reinsert_old_id_traps` (ABA prevention), `exhausted_remove_retires`, `retired_slot_never_reallocated`, `pairMut_same_id_traps`, `pairMut_distinct_disjoint_dense`, `distinct_live_handles_disjoint_dense`, `table_remove_blocked_by_view_loan`. |
| `Ownership/Concurrency.lean` | 449 | 20 / 0 | `Send`/`Sync` transfer rules (`send_implies_sync`, `Chan<T>` rejects borrowed views even inside `Option`/`Tuple`/`Struct`/`Enum`), `accessesConflict_symm`, `allTasksDisjoint_implies_footprintsDisjoint`, `schedule_race_free`, and `checked_tasks_race_free` across arbitrary interleaving schedules `sched : List Nat`. |
| `Ownership/Safety.lean` | 2,799 | 41 / 23 | 17-statement operational semantics + static checker with `AccessKey` epochs (`path`, `range`, `colFields`), stored-view borrower transfer on move, `SimRel` preservation (`checkStmt_safe`, `checkProgram_safe`, `checkProgram_no_double_free`, `checkIf_safe`, `checkWhile_safe` for unbounded `k : Nat`, `checkScopeExit_no_unconsumed_linear`), explicit exclusivity/no-UAF/escape theorems (`checkBorrowMut_excludes_overlapping_loan`, `checkWriteOwner_excludes_overlapping_loan`, `checkWriteView_excludes_overlapping_other_loan`, `checkMakeClosureMut_excludes_overlapping_loan`, `checkMove_no_loan_on_region`, `checkDrop_no_loan_on_region`, `checkTableRemove_no_loan_on_region`, `checkDerefOut_blocks_local_view`), plus 25 positive/negative controls covering E05, L02, `@linear`, and `FnOnce`. |
| `Ownership/CoreSlimeCheck.lean` | 775 | 4 / 0 | Pure structural Core Slime checker (rules R2/R3/R4/R5/R7: moves, views, loans, `from` returns, `mview` exclusivity, `Clock`/`Fs` effects, task captures & `max >= 1`) plus 4 proved regression theorems. |
| `Main.lean` | 426 | 0 / 0 | Fuel-bounded S-expression parser and extracted native CLI (`slime-ownership-checker`) calling the proved functions directly (`self-test`, `core <file>`, `core-batch`, `stmt-batch`). |

Total: **116 public theorems + 24 private theorems** (all 116 public theorems dynamically audited via `#print axioms` to depend only on Lean's standard axioms `{propext, Classical.choice, Quot.sound}`, and `leanchecker Ownership` independently replays the full compiled kernel environment).

## Commands

Run the fail-closed verification gate (never installs or downloads anything; pass
`LEAN_BIN` if Lean 4.33.1 is not on `PATH` or under `~/.elan/toolchains`):

```bash
LEAN_BIN=/path/to/lean-4.33.1/bin bash formal/ownership/verify.sh
```

What `verify.sh` checks:
1. Comment-stripped escape-hatch scan across all `.lean` files (`lakefile.lean` excluded).
2. `lake clean && lake build Ownership slime-ownership-checker` (zero errors, zero warnings).
3. `leanchecker Ownership` independent kernel replay (when available in the Lean toolchain).
4. Dynamic `#print axioms` audit over every public `theorem` in `Ownership/*.lean`.
5. `slime-ownership-checker self-test` (16/16 checks).
6. 4 Lean mutation controls (`mutant_no_store_loan`, `mutant_no_write_conflict`,
   `mutant_no_move_loan`, `mutant_allow_linear_drop`) confirming the guards are load-bearing.

Run the differential corpus comparison harness against H03 (`formal/semantics/`) and
E05 (`experiments/v010/e05/`):

```bash
python3 formal/ownership/compare_corpus.py --generated 100000 --workers 8 --chunk 5000
```

Pass `--slime target/release/slime` to also run `slime check` (check-only, never executing
unsafe fixtures) on the 90 E05 `.slime` files.

## Proof-discovered preconditions & design facts

- `Places.collectLiveDropPlaces_covers_exact` requires `validMovedAt` (no moved path
  descending strictly below an atomic `.owned`/`.scalar` leaf); otherwise L02's
  `collect_live_drop_places` returns `[]` even if the leaf itself is unmoved.
- `Safety.Stmt.move` must transfer `src`'s borrower role in `cs.loans` to `dst`
  (`transferBorrower`) so stored-view loans held inside a moved container are preserved.
- Whole-region epochs falsely invalidate disjoint sibling field, subslice, and column
  views on write; keying `MemObj.epoch` by `AccessKey := { path, range, colFields }` and
  bumping only overlapping keys (`keysOverlap`) makes disjoint writes provably sound.
- `CoreSlimeCheck` originally stamped `get`/`set` `mview` uses at `c3.pos` (the start of
  the next expression), causing 2 false conflicts (`hand/mview_last_use_owner_read`,
  `hand/mview_then_owner_read`); stamping at `c3.pos - 1` matches `core_check.py`'s
  `expr_max_nid` and produced 0 disagreements across 20M generated programs.
- `Main.parseExprFuel` originally placed the 3-element binary-op arm above `tasks`,
  swallowing `(tasks (max 0) (spawn 1))` and 2-spawn `(tasks ...)` forms; moving `tasks`
  above it eliminated all fixture and generated parse errors.

## Known gaps & honest disclosures

- **Core Slime vs live `slime-mir` at 10M scale:** The 10M accept + 10M reject differential
  run in `compare_corpus.py` compares `slime-ownership-checker` against H03's reference
  checker (`formal/semantics/core_check.py`), covering 7 accept families and 19 planted
  reject tags. It does **not** run 10M programs through the live Rust `slime-mir` checker
  (which parses `.slime`, not `.core`). A34's "real compiler at 10M" bar remains open.
- **CI integration:** `.github/workflows/ci.yml` was not modified by C02 (outside C02's
  claimed write set). Wiring `bash formal/ownership/verify.sh` into CI with a pinned
  Lean 4.33.1 toolchain remains open.
- **Child mutable reborrow writes (`Safety.lean`):** `checkStmt` currently rejects
  `writeView` on a child mutable reborrow (`borrowFromView`) because its frozen parent's
  loan is still active on the same key (sound/conservative; never admits an unsafe
  program). `accepts_reborrow_then_parent_after_drop` reads the child, drops it, and
  writes the parent.
- **`tableRemove_preserves_inv` (`Tables.lean`):** `tableInsertIntoSlot_preserves_inv` is
  proved, while full `TableInv` preservation through `tableRemove`'s `foldl`/`idxOf?`
  reindexing is not yet proved. Removal blocking under loans, stale-gen trapping, ABA
  prevention (`remove_then_reinsert_old_id_traps`), and retirement are proved.
- **E05 loop flattening (`compare_corpus.py`):** `translate_e05_to_stmts` flattens `loop`
  bodies once into straight-line `Safety.Stmt` commands (unbounded loops are proved
  separately in `Safety.checkWhile_safe` under a back-edge fixed-point invariant).
- **Unified Core Slime ↔ S01 concurrency semantics:** `CoreSlimeCheck.lean` covers H03's
  task-capture and `max >= 1` rules (R7), while `Concurrency.lean` separately proves
  data-race freedom across arbitrary interleavings `sched : List Nat` and `Send`/`Sync`
  channel rules (`E0425`/`E0421`); the two ASTs are not yet fused into a single theorem.
- **Inherited L02 compiler limits:** `u64` >64-param return-loan mask (soundly rejects
  `>=64` with `E_BORROW_ESCAPE`), HIR view/loan pass still retained alongside MIR,
  `BorrowRange::overlaps` checks `a == b` (inverted `a > b` also has no member, so still
  sound), `compose_borrow_range` falls back conservatively to `Some(p)` on non-constant
  parent starts, and the `access.rs:45` `Vec`/`Map`/`Set` closure-param note.
