# C02 Evidence — Machine-checked ownership proofs

## Summary

Implemented zero-dependency Lean 4.33.1 ownership proofs under `formal/ownership/` covering
place paths/ranges/columns/bitplanes/partial-move drops (`L02`), generational `table<T>`
and `Id<T>` safety, `Send`/`Sync` channel restrictions and arbitrary-interleaving
data-race freedom, 17-statement operational soundness (`no-UAF`, `no-double-drop`,
exclusivity / never two writers, stored-view borrower transfer, `@linear`, `FnOnce`,
unbounded loops), and H03 Core Slime static rules (`R2`/`R3`/`R4`/`R5`/`R7`).

Extracted a native checker binary (`slime-ownership-checker`, `2.6 MiB`) directly from the
proved Lean functions (zero `partial`, zero `unsafe`, zero `sorry`, zero external packages)
and cross-checked it against H03's Core Slime fixtures (`56/56`), **10,000,000 accepted +
10,000,000 rejected** H03 generated Core Slime programs (`0` parse errors, `0`
disagreements vs `core_check.py`), and all **90** E05 `.slime` files alongside the live
L02 Rust compiler (`slime check`).

## Revision & Environment

- Branch: `v0.1.0/work/C02-prove-the-ownership-rules-by-machine`
- Merged base commit (`origin/v0.1.0/integration`): `214d6b7a3e07b6de44a98ffae87fefa61d453018` (includes H03, E05, L02 `0503089c`, S02 `58fafde0`, PR #71 `614019d7`, PR #72 `1b599aca`, B02 `214d6b7a`)
- Tested merge commit before adding this evidence doc: `ffd39c02` (code-complete tree under `formal/ownership/` unchanged in the evidence commit)
- Write set: `formal/ownership/`, `docs/v0.1.0/evidence/orders/C02/README.md` (no changes outside claimed paths)
- Host: macOS ARM64 (`18` logical CPUs)
- Lean: `Lean (version 4.33.1, arm64-apple-darwin24.6.0, commit 819816b2e0a3bf405af45ae5c7af2491d8f5bee6, Release)`
- Lake: `Lake version 5.0.0-src+819816b (Lean version 4.33.1)`
- External Lean dependencies: `0` (`formal/ownership/lake-manifest.json` has `packages: []`)
- Rust build (for live E05 `slime check` and `check_docs_codeblocks.sh`): release profile with `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=3`; `target/` (`447 MiB`) removed after verification.

## Files Delivered

- `formal/ownership/lean-toolchain`, `lakefile.lean`, `lake-manifest.json`, `.gitignore`, `Ownership.lean`, `README.md`
- `formal/ownership/Ownership/Places.lean` (`1,062` lines, `38` public / `1` private theorems)
- `formal/ownership/Ownership/Tables.lean` (`412` lines, `13` public / `0` private theorems)
- `formal/ownership/Ownership/Concurrency.lean` (`449` lines, `20` public / `0` private theorems)
- `formal/ownership/Ownership/Safety.lean` (`2,799` lines, `41` public / `23` private theorems)
- `formal/ownership/Ownership/CoreSlimeCheck.lean` (`775` lines, `4` public / `0` private theorems)
- `formal/ownership/Main.lean` (`426` lines — fuel-bounded S-expression parser and extracted native CLI)
- `formal/ownership/verify.sh` (fail-closed verification gate)
- `formal/ownership/compare_corpus.py` (differential harness for H03 and E05)

Total: **116 public theorems + 24 private theorems** across `5,497` lines of Lean proof code.

## Commands Executed

```bash
LEAN_BIN=/path/to/lean-4.33.1/bin bash formal/ownership/verify.sh
```

```bash
python3 formal/ownership/compare_corpus.py --generated 10000000 --workers 12 --chunk 5000
```

```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=3 cargo build --locked --release -p slime-cli
```

```bash
python3 formal/ownership/compare_corpus.py --generated 0 --slime target/release/slime
```

```bash
SLIME_BIN_PREBUILT=1 SLIME_BIN="$PWD/target/release/slime" bash tools/check_docs_codeblocks.sh
```

```bash
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

```bash
git diff --check origin/v0.1.0/integration
```

## Expected vs Observed Results

### 1. Fail-closed proof gate (`verify.sh` on `ffd39c02`)

- **Expected:** Zero escape hatches, clean build with zero errors/warnings, independent `leanchecker` replay passes, every public theorem uses only `{propext, Classical.choice, Quot.sound}`, all self-tests pass, all mutation controls fail when guards are removed.
- **Observed (exit `0`, wall time `11.998 s`, `16.20s user 5.07s system 177% cpu`):**
  - `PASS: escape-hatch scan clean across 8 Lean files (0 hits).`
  - `Build completed successfully (17 jobs).` (zero errors, zero warnings)
  - `PASS: leanchecker independently re-verified Ownership.`
  - `PASS: axiom audit verified 116/116 theorems (only standard Lean axioms).`
  - `PASS: 16/16 extracted Lean checker self-tests`
  - `PASS: 4/4 mutation controls confirm guards are load-bearing.`

### 2. Mutation / failing controls (load-bearing guards)

Each mutant removes one safety check from `Safety.checkStmt` and verifies that the original proved checker rejects the unsafe sequence while the mutant erroneously accepts it:

| Control | Removed guard | Proved checker | Mutant |
| --- | --- | --- | --- |
| `mutant_no_store_loan` | `storeView` loan registration | REJECT | ACCEPT |
| `mutant_no_write_conflict` | `writeOwner` conflict check | REJECT | ACCEPT |
| `mutant_no_move_loan` | `move` live-loan check | REJECT | ACCEPT |
| `mutant_allow_linear_drop` | `@linear` implicit `drop` refusal | REJECT | ACCEPT |

Additional failing/passing controls are proved as kernel theorems in `Ownership/Safety.lean` (25 theorems) and `Ownership/CoreSlimeCheck.lean` (4 theorems), and executed via `slime-ownership-checker self-test` (16/16).

### 3. Differential H03 & E05 corpus comparison (`compare_corpus.py`)

#### H03 fixtures & 20M generated Core Slime run (vs `formal/semantics/core_check.py`)

- **Accept families (sampled over 1,000 seeds):** `effects`, `mixed`, `moves`, `pure`, `tasks`, `trap`, `views`
- **Reject tags (sampled over 1,000 seeds, 19 tags):** `borrow_move`, `clear_live_view`, `double_move`, `missing_effect`, `move_borrowed_param`, `move_use`, `mutate_live_view`, `mview_overlap`, `not_mutable_call`, `not_mutable_push`, `not_mutable_set`, `read_owner_mview`, `task_move_outer`, `task_mutate_outer`, `tasks_max_zero`, `underdeclared_uses`, `unsupported_fs`, `unsupported_fs_probe`, `view_escape`

| Suite | Count | Parse errors | Lean accepted | Lean rejected | Disagreements vs `core_check.py` | Elapsed | Rate |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| H03 `hand/*.core` | `29` | `0` | `29` | `0` | `0` | — | — |
| H03 `reject/*.core` | `27` | `0` | `0` | `27` | `0` | — | — |
| H03 generated `accept` | `10,000,000` | `0` | `10,000,000` | `0` | `0` | `122.908 s` | `81,361.8/s` |
| H03 generated `reject` | `10,000,000` | `0` | `0` | `10,000,000` | `0` | `50.252 s` | `198,996.5/s` |

#### E05 `.slime` corpus (extracted Lean checker vs live L02 `slime check`, check-only)

| Suite | Count | Lean `REJECT` / `OK` | Live `slime check` accepted | Translate errors | Bad cases |
| --- | ---: | ---: | ---: | ---: | ---: |
| Unsafe (`programs/unsafe/*.slime` + `n13`, `helper_return`, `helper_return_interp`) | `46` | `46/46` rejected | `0/46` accepted | `0` | `0` |
| Valid (`programs/valid/*.slime` + `helper_return_valid`) | `44` | `44/44` accepted | `44/44` accepted | `0` | `0` |

### 4. Repository hygiene & doc verification

- `tools/check_docs_codeblocks.sh`: `OK: verified 71 slime code blocks (check=11, run=32, compile_fail=28, ignore=0, legacy_spec_fragments=0)`
- `swarm.py verify --against origin/v0.1.0/integration`: exit `0` (`Nothing was dropped or reworded since origin/v0.1.0/integration.`)
- `git diff --check origin/v0.1.0/integration`: exit `0`

## Defects Caught by Our Own Harness During C02

1. `Main.parseExprFuel` matched 3-element lists (`.list [.atom op, l, r]`) before `tasks`, causing parse errors on `(tasks (max 0) (spawn 1))` and 2-spawn `(tasks ...)` fixtures (`8/56` H03 fixtures and `246/4,000` initial generated seeds). Fixed by moving the `tasks` arms above the binary-op arm.
2. `CoreSlimeCheck` stamped `get`/`set` `mview` uses at `c3.pos` (the start of the next expression) rather than `c3.pos - 1` (`expr_max_nid`), producing 2 false conflicts (`hand/mview_last_use_owner_read`, `hand/mview_then_owner_read`). Fixed to match `core_check.py`.
3. `compare_corpus.py`'s E05 translator initially dropped parent views before child reborrows on `v07`, `v25`, `v31`, and `helper_return_valid`; updated to drop in child-before-parent order (leaving `Safety.lean` unweakened).

## Costs

- Clean `verify.sh` (full rebuild + `leanchecker` + `#print axioms` + self-test + 4 mutants): `11.998 s` wall clock
- `formal/ownership/.lake` build cache (gitignored): `26 MiB`
- Extracted native binary `slime-ownership-checker`: `2.6 MiB`
- Rust release `target/` (temporary, removed after verification): `447 MiB`
- Release `slime-cli` build time: `2m 46s` (`CARGO_BUILD_JOBS=3`)
- 20M H03 differential run (10M accept + 10M reject, 12 workers): `2m 53s`

## Open Risks & Honest Gaps (A01, A02, A34)

- **A34 — Live `slime-mir` at 10M scale:** The 10M accept + 10M reject comparison runs against H03's `core_check.py` (Core Slime reference checker), not 10M `.slime` programs through the live Rust `slime-mir` checker. The live `slime check` binary was cross-checked on E05's 90 `.slime` files (`0/46` unsafe accepted, `44/44` valid accepted).
- **CI wiring:** `.github/workflows/ci.yml` was intentionally not edited (outside C02's claimed write set). Adding `bash formal/ownership/verify.sh` to CI with a pinned Lean 4.33.1 toolchain remains open.
- **Child mutable reborrow writes (`Safety.lean`):** `checkStmt` conservatively rejects `writeView` on a child mutable reborrow (`borrowFromView`) because its frozen parent's loan remains active on the same key (sound/conservative). `accepts_reborrow_then_parent_after_drop` tests reading the child, dropping it, and writing the parent.
- **`Tables.tableRemove_preserves_inv`:** `tableInsertIntoSlot_preserves_inv` is proved; full `TableInv` preservation through `tableRemove`'s `foldl`/`idxOf?` reindexing is not yet proved (stale-gen trapping, loan blocking, ABA prevention `remove_then_reinsert_old_id_traps`, and retirement are proved).
- **E05 loop flattening (`compare_corpus.py`):** `translate_e05_to_stmts` flattens `loop` bodies once for straight-line `Safety.Stmt` checking; unbounded loop soundness is proved separately in `Safety.checkWhile_safe` under a back-edge fixed-point invariant.
- **Unified Core Slime ↔ S01 concurrency semantics:** `CoreSlimeCheck.lean` models H03's task-capture and `max >= 1` rules (R7), while `Concurrency.lean` separately proves data-race freedom across arbitrary interleavings `sched : List Nat` and `Send`/`Sync` channel rules (`E0425`/`E0421`); the two ASTs are not yet unified under a single theorem.
- **A02 — Inherited L02 limits & full Rust suite:** L02 retains its `u64` >64-param return-loan mask (soundly rejecting `>=64`), retained HIR view/loan pass, `BorrowRange::overlaps` `a == b` empty check (inverted `a > b` also empty), conservative `compose_borrow_range` non-const start fallback, and `access.rs:45` `Vec`/`Map`/`Set` closure-param note. The full 1,167 historical invalid cases + 144 move controls + 100k Rust place-model edits are tested in L02/E05 rather than re-run here.
- **A01 — Escape-hatch scanner scope:** `verify.sh` excludes `lakefile.lean` (Lake build DSL); all 8 proof/CLI `.lean` files have `0` hits.
