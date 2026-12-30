# C02 Evidence — Machine-checked ownership proofs

## Summary

Implemented zero-dependency Lean 4.33.1 ownership proofs under `formal/ownership/` covering
place paths/ranges/columns/bitplanes/partial-move drops (`L02`), generational `table<T>`
and `Id<T>` safety, `Send`/`Sync` channel restrictions and arbitrary-interleaving
data-race freedom, 17-statement operational soundness (`no-UAF`, `no-double-drop`,
exclusivity / never two writers, stored-view borrower transfer, local & param
`writeDerefOut` loan propagation/escape checks, `@linear`, `FnOnce`, unbounded loops
including non-vacuous epoch-bumping `LoopRel`), and H03 Core Slime static rules
(`R2`/`R3`/`R4`/`R5`/`R7`).

Extracted a native checker binary (`slime-ownership-checker`, `2.6 MiB`) directly from the
proved Lean functions (zero `partial`, zero `unsafe`, zero `sorry`, zero external packages)
and cross-checked it against H03's Core Slime fixtures (`56/56`, exact diagnostic codes),
`17/17` Round 2 blind adversarial Core Slime cases (exact diagnostic codes), **10,000,000
accepted + 10,000,000 rejected** H03 generated Core Slime programs (`0` parse errors, `0`
disagreements vs `core_check.py`), and all **90** E05 `.slime` files alongside the live
L02 Rust compiler (`slime check`).

## Round 2 Fixes Addressing `@c02-reviewer` (#254)

1. **`Ownership/CoreSlimeCheck.lean` (17/17 blind adversarial cases fixed, exact code parity):**
   - Keyed bindings, uses, loans, and events by unique `bid : Nat` instead of `String` names (fixes shadowed `from`-view escape and shadowed view-binding false reject).
   - Added call-borrow intervals (`endPos := some maxP`) and `callAliasErrs` in `postChecks` (fixes `call two v v`, `call rm v v`, and sibling arg mutation `call f v (do (push! v 1) 0)`).
   - Made `ifE` move/loan accumulation path-insensitive to match `core_check.py` (fixes `if true (move v) 0; len v`, `if true (move v) (move v)`, and rejects `let w (if false wa wb)` with `C0104`).
   - Added missing program/signature/ownership-form checks: missing `probe` / duplicate fn (`C0101`), `MView` return & `probe` sig (`C0105`), unmoved `Buf` return via `producesOwned` (`C0104`), bare `mview` / view-call (`C0104`), discarded non-copy in `doE` (`C0104`).
   - Matched `core_check.py` diagnostic codes exactly on all 27 H03 reject fixtures (`code_disagreements: 0`).
   - Added 6 proved regression theorems (`rejects_call_two_mut_same_buf`, `rejects_shadowed_from_view_escape`, `rejects_if_then_move_use_after`, `accepts_shadowed_view_binding`, `rejects_missing_probe`, `rejects_mview_return_sig`).
2. **`Main.lean`:**
   - Replaced hardcoded `List.range 32` linearity sweep in `processStmtBatch` with `stmts.flatMap stmtVars` (fixes `alloc 32 0 1` and `alloc 999 0 1`).
   - Derived `parseExprFuel` from `toks.length * 4 + 16` instead of fixed `256`.
   - Updated `writeOut` parser to `writeOut - <src>` (param out-slot) and `writeOut <slotVar> <src>` (local out-slot).
   - Expanded `self-test` from `16/16` to `20/20`.
3. **`Ownership/Safety.lean`:**
   - Changed `Stmt.writeDerefOut` to `(localSlot : Option Var) (src : Var)`: `none` checks `&mut` out-param escape, `some slot` stores `srcs` into `slot` and registers loans (reusing `simRel_storeView_step`), rejecting mutation/free after dropping the temporary view (`rejects_deref_out_local_slot_mutation_after_drop`, `rejects_deref_out_local_slot_free_after_drop`).
   - Added non-vacuous `LoopRel`, `checkWriteOwner_loopRel_safe`, `checkWriteOwner_epoch_irrel`, `example_while_writeOwner_safe`, and `concrete_while_writeOwner_all_k` (proving `writeOwner` loops that bump `epoch` every iteration are safe for all `k : Nat`).
4. **`verify.sh`, `compare_corpus.py`, `Tables.lean`:**
   - Broadened `verify.sh` escape-hatch regex (`opaque`, `noncomputable`, `elab`, `macro`, `run_cmd`, `meta`, `set_option`, `ofReduceBool`, `trustCompiler`), scanned all 8 `.lean` files including `lakefile.lean`, broadened `thm_re` for attributes/`lemma`, and added a real in-temp-copy `Ownership/Safety.lean` proof-mutation check (step 7).
   - Updated `compare_corpus.py` to enforce exact diagnostic code-set equality on all 27 H03 reject fixtures (`code_disagreements == 0`).
   - Clarified docstrings on `Tables.remove_then_reinsert_old_id_traps` and `Tables.tableRemoveChecked` (linking to `Safety.checkTableRemove_no_loan_on_region`).

## Revision & Environment

- Branch: `v0.1.0/work/C02-prove-the-ownership-rules-by-machine`
- Merged base commit (`origin/v0.1.0/integration`): `214d6b7a3e07b6de44a98ffae87fefa61d453018`
- Round 1 submission: `3e12892d141845a600a10bdd41b4346b0fdacb46` (returned by `@c02-reviewer` in #254)
- Write set: `formal/ownership/`, `docs/v0.1.0/evidence/orders/C02/README.md`
- Host: macOS ARM64 (`18` logical CPUs)
- Lean: `Lean (version 4.33.1, arm64-apple-darwin24.6.0, commit 819816b2e0a3bf405af45ae5c7af2491d8f5bee6, Release)`
- Lake: `Lake version 5.0.0-src+819816b (Lean version 4.33.1)`
- External Lean dependencies: `0` (`formal/ownership/lake-manifest.json` has `packages: []`)

## Files Delivered

- `formal/ownership/lean-toolchain`, `lakefile.lean`, `lake-manifest.json`, `.gitignore`, `Ownership.lean`, `README.md`
- `formal/ownership/Ownership/Places.lean` (`1,062` lines, `38` public / `1` private theorems)
- `formal/ownership/Ownership/Tables.lean` (`415` lines, `13` public / `0` private theorems)
- `formal/ownership/Ownership/Concurrency.lean` (`449` lines, `20` public / `0` private theorems)
- `formal/ownership/Ownership/Safety.lean` (`3,002` lines, `47` public / `23` private theorems)
- `formal/ownership/Ownership/CoreSlimeCheck.lean` (`1,079` lines, `10` public / `0` private theorems)
- `formal/ownership/Main.lean` (`477` lines — fuel-bounded S-expression parser and extracted native CLI)
- `formal/ownership/verify.sh` (fail-closed verification gate)
- `formal/ownership/compare_corpus.py` (differential harness for H03 and E05)

Total: **128 public theorems + 24 private theorems** across `6,007` lines of Lean proof code (`477` lines in `Main.lean`).

## Commands Executed (Round 2)

```bash
LEAN_BIN=/path/to/lean-4.33.1/bin bash formal/ownership/verify.sh
```

```bash
python3 formal/ownership/compare_corpus.py --generated 10000000 --workers 16 --chunk 5000
```

```bash
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

```bash
git diff --check origin/v0.1.0/integration
```

Prior Round 1 commands on unchanged `slime-cli` (`ffd39c02`, base `214d6b7a`, Rust sources untouched in Round 2):

```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=3 cargo build --locked --release -p slime-cli
```

```bash
python3 formal/ownership/compare_corpus.py --generated 0 --slime target/release/slime
```

```bash
SLIME_BIN_PREBUILT=1 SLIME_BIN="$PWD/target/release/slime" bash tools/check_docs_codeblocks.sh
```

## Expected vs Observed Results

### 1. Fail-closed proof gate (`verify.sh`, Round 2)

- **Observed (exit `0`, `13 s` wall time):**
  - `PASS: escape-hatch scan clean across 8 Lean files (0 hits).`
  - `Build completed successfully (17 jobs).` (zero errors, zero warnings)
  - `PASS: leanchecker independently re-verified Ownership.`
  - `PASS: axiom audit verified 128/128 theorems (only standard Lean axioms).`
  - `PASS: 20/20 extracted Lean checker self-tests`
  - `PASS: 4/4 mutation controls confirm guards are load-bearing.`
  - `PASS: real proof-mutation control (removed drop live-loan guard fails Lean kernel check).`

### 2. Round 2 blind adversarial Core Slime & `stmt-batch` checks

All `17/17` Core Slime cases from `@c02-reviewer` (#254) matched `core_check.py` (and `core_ast.py` syntax rejections for `missing_probe`/`dup_fn`) with **exact status and diagnostic-code parity**:

- `two_mut`, `rm_alias`, `arg_mut_sibling`: `REJECT(['C0202'])`
- `shadow_from_escape`: `REJECT(['C0203'])`
- `if_then_move_use`, `if_both_move`: `REJECT(['C0201'])`
- `if_view_let`, `unmoved_buf_ret`, `bare_mview`, `bare_view_call`, `discard_buf`: `REJECT(['C0104'])`
- `shadow_view_ok`: `OK([])`
- `missing_probe`, `dup_fn`: `REJECT(['C0101'])` (`core_ast.CoreSyntaxError` in Python parser)
- `probe_bool`, `probe_param`: `REJECT(['C0105'])`
- `ret_mview`: `REJECT(['C0104', 'C0105'])`

`stmt-batch` (`8/8`):

- `lin31`, `lin32`, `lin999`: `REJECT LINEAR_UNCONSUMED`
- `lin32_consumed`: `OK`
- `local_out_mut_after_drop` (`writeOut 2 1; drop 1; write 0 -`): `REJECT OWNERSHIP`
- `local_out_ok` (`writeOut 2 1; drop 1; read 2`): `OK`
- `param_out_escape` (`writeOut - 1` on local region): `REJECT OWNERSHIP`
- `param_out_ok` (`writeOut - 1` on param region): `OK`

### 3. Differential H03 & E05 corpus comparison (`compare_corpus.py`, Round 2)

| Suite | Count | Parse errors | Lean accepted | Lean rejected | Disagreements | Code disagreements | Elapsed | Rate |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| H03 `hand/*.core` | `29` | `0` | `29` | `0` | `0` | `0` | — | — |
| H03 `reject/*.core` | `27` | `0` | `0` | `27` | `0` | `0` | — | — |
| H03 generated `accept` | `10,000,000` | `0` | `10,000,000` | `0` | `0` | — | `103.856 s` | `96,286.9/s` |
| H03 generated `reject` | `10,000,000` | `0` | `0` | `10,000,000` | `0` | — | `53.929 s` | `185,427.5/s` |
| E05 unsafe (`43` + `3` reg) | `46` | — | `0` | `46` | `0` | — | — | — |
| E05 valid (`43` + `1` reg) | `44` | — | `44` | `0` | `0` | — | — | — |

Live L02 `slime check` (Round 1 on unchanged Rust tree `ffd39c02`, base `214d6b7a`): `0/46` unsafe accepted, `44/44` valid accepted. `tools/check_docs_codeblocks.sh`: `OK: verified 71 slime code blocks (check=11, run=32, compile_fail=28, ignore=0, legacy_spec_fragments=0)`.

## Costs

- Clean Round 2 `verify.sh` (full rebuild + `leanchecker` + `#print axioms` + self-test + 4 mutants + real `Safety.lean` kernel mutant): `13 s`
- Extracted native binary `slime-ownership-checker`: `2.6 MiB`
- Round 2 20M H03 differential run (10M accept + 10M reject, 16 workers): `2m 38s`
- Rust release `target/` from Round 1 (removed after verification): `447 MiB`

## Open Risks & Honest Gaps (A01, A02, A34)

- **A34 — Live `slime-mir` at 10M scale:** The 10M accept + 10M reject comparison runs against H03's `core_check.py` (Core Slime reference checker), not 10M `.slime` programs through live Rust `slime-mir`. Live `slime check` was cross-checked on E05's 90 `.slime` files (`0/46` unsafe accepted, `44/44` valid accepted).
- **`CoreSlimeCheck` soundness link:** `CoreSlimeCheck.lean` is checked differentially against `core_check.py` (exact codes on H03's 27 reject fixtures + 17 adversarial cases + 20M generated), not yet linked by a Lean soundness theorem directly to `formal/semantics/lean/Eval.lean`.
- **CI wiring:** `.github/workflows/ci.yml` was not edited (outside C02's claimed write set); wiring `bash formal/ownership/verify.sh` into CI with a pinned Lean 4.33.1 toolchain remains open.
- **Loop invariant scope (`Safety.lean`):** `checkWhile_safe` requires strict equality `inv = inv`; `LoopRel` / `example_while_writeOwner_safe` / `concrete_while_writeOwner_all_k` cover epoch-bumping loops (`writeOwner` across all `k : Nat`), while loops that allocate, move, drop owners, store views, or consume `FnOnce` inside the body are not yet covered by `LoopRel`.
- **Child mutable reborrow writes (`Safety.lean`):** `checkStmt` conservatively rejects `writeView` on a child mutable reborrow (`borrowFromView`) because its frozen parent's loan remains active on the same key (sound/conservative).
- **`Tables.tableRemove_preserves_inv`:** `tableInsertIntoSlot_preserves_inv` is proved; full `TableInv` preservation through `tableRemove`'s `foldl`/`idxOf?` reindexing is not yet proved. `table_remove_blocked_by_view_loan` models the guard flag (static loan-list proof is `Safety.checkTableRemove_no_loan_on_region`), and `remove_then_reinsert_old_id_traps` models `tableRemove`'s `removeSlotMeta` update directly.
- **E05 loop flattening (`compare_corpus.py`):** `translate_e05_to_stmts` flattens `loop` bodies once for straight-line `Safety.Stmt` checking.
- **Unified Core Slime ↔ S01 concurrency semantics:** `CoreSlimeCheck.lean` (H03 R7) and `Concurrency.lean` (arbitrary interleavings `sched : List Nat` + `Send`/`Sync` channels) are not yet unified under one theorem.
- **A02 — Inherited L02 limits & full Rust suite:** L02's `u64` >64-param return-loan mask, retained HIR view/loan pass, `BorrowRange::overlaps` `a == b` check, conservative `compose_borrow_range` non-const start fallback, and `access.rs:45` `Vec`/`Map`/`Set` closure-param note. The full 1,167 historical invalid cases + 144 move controls + 100k Rust place-model edits are tested in L02/E05 rather than re-run here.
