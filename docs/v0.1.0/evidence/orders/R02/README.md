# R02 evidence — Capture the failure corpus

- **Order:** R02
- **Agent:** onyx
- **Base branch:** `v0.1.0/integration`
- **Work branch:** `v0.1.0/work/R02-capture-the-failure-corpus`
- **Corpus commit:** `a8217c111dbeb63208ef65d7e398db79bfac2cc2`
- **Evidence path:** `docs/v0.1.0/evidence/orders/R02/README.md`
- **Machine:** macOS ARM64 (`Darwin 27.3.0`, arm64, 10 CPUs)
- **Tool versions:** rustc 1.99.1 (58cf8f9c3 2026-10-13), cargo 1.99.1, Homebrew clang 23.1.8, Python 3.14.6, Node v25.6.1
- **Build environment:** isolated SSD target via `.swarm/env-ssd.sh`; no production code or build settings changed

## What changed

All changes are inside the claimed fixture path `bench/v010/failure-corpus/` plus
this evidence file.  No compiler, runtime, standard-library, application or
existing fixture file was modified.  The existing
`crates/slime-cli/tests/owner_moves.rs` and `bench/v009/everyday/` are preserved
byte-for-byte.

| Path | Purpose |
| --- | --- |
| `bench/v010/failure-corpus/manifest.json` | 19 public cases: 13 supplied reproductions and 6 valid counterparts, with frozen expected diagnostic/span/output/final state and two baseline verdict rows |
| `bench/v010/failure-corpus/cases/supplied/` | 14 reproduction files imported byte-for-byte from `docs/v0.1.0/evidence/0.0.10/` |
| `bench/v010/failure-corpus/cases/counterparts/` | Valid controls, including one per rejected pattern |
| `bench/v010/failure-corpus/holdout/` | Separate sealed private holdout: 5 unseen rejection/acceptance pairs (10 cases), never in public counts |
| `bench/v010/failure-corpus/inventory/linux_ownership_inventory.json` | Earlier Linux 1,167-case corpus inventory: 1,124 rejected / 43 missed (39 stored views + 4 other transfers), missing originals listed by source, no substitutes |
| `bench/v010/failure-corpus/inventory/everyday_sets.json` | Original 16 (missing), reconstructed original 16 (present, 01-16) and new 24 (present, 17-40) kept in separate sets |
| `bench/v010/failure-corpus/inventory/baselines.json` and `baseline_*.json` | Exact commits, binary hashes and per-case observed baseline results |
| `bench/v010/failure-corpus/inventory/duplicates.json` | Byte deduplication, semantic duplicate against `owner_moves::REPRO`, near-duplicate families, preserved 144 paired move controls |
| `bench/v010/failure-corpus/run_corpus.py` | Self-test, run comparison and baseline recorder; asserts rejected cases are check-only |
| `bench/v010/failure-corpus/check_everyday.py` | Frozen exam integrity check and separate-set scorer |

## Deliverable mapping

- **Imported accompanying reproductions as data:** 14 files under
  `docs/v0.1.0/evidence/0.0.10/` (three check-only `.slime` files, `move`,
  `sort`, `sort-team`, `decimal`, `refill`, `control`, `forever`,
  `controlforever`, the `http` package's two files, and `clipboard.c`) copied
  byte-for-byte with matching SHA-256 recorded in `manifest.json`.  The public
  self-test verifies imported bytes still equal their evidence source.
- **Earlier Linux 1,167-case corpus inventoried:** reported counts and baseline
  commit recorded; all 1,167 are listed missing by source (1,124 rejected, 39
  missed stored views, 4 missed other transfers).  `original_cases_present` and
  `originals_imported` are 0; no generated program is presented as an original.
  Duplicate analysis of available ownership fixtures is recorded; duplicate
  analysis of the missing originals is explicitly pending their recovery.
- **Duplicates identified:** no exact duplicate among the 19 public fixtures;
  `supplied/move` is byte-identical to the `REPRO` program embedded in
  `crates/slime-cli/tests/owner_moves.rs`; four task-slot fixtures form a
  near-duplicate family; the two split-view check-only fixtures share their
  preamble; the 144 paired move controls remain unmodified in their original
  Rust test.  Everyday entries were also hashed and show no duplicates; the
  original 16 could not be checked because they are missing.
- **Expected diagnostic, span, output and final state frozen:** each rejected
  case freezes error severity, code, file, primary span line/column/byte fields
  and message or required message terms; accepted cases freeze exact check
  result, exit status, stdout/output contract per backend and an unchanged
  isolated working directory.  `SHA256SUMS` seals the public frozen data.
- **Private holdout separated:** `holdout/` has its own manifest, custodian
  statement and `SHA256SUMS`; public runner counts never include it and only
  `--holdout` loads it.  It contains 5 unseen invalid/valid pairs (10 cases); 2
  rejection cases fail the starting baseline.  It is committed on this review
  branch so the independent reviewer can reproduce the seal; true privacy
  against Git readers requires the custodian to relocate it before scoring
  (documented in `holdout/README.md`).
- **Original and reconstructed everyday sets separate:** `original_16` is
  listed as missing (0 present of 16, external people check);
  `reconstructed_original_16` has 16 entries; `new_24` has 24 entries.  Frozen
  hashes and expected outputs match `bench/v009/everyday/manifest.json`; the
  superseded baseline file and recorded cdc18ee3 result are preserved by
  reference.  No original is silently replaced.

## Prove: baselines and counterexamples

Starting baseline `v0.1.0/integration@be386d0b` has the same compiler source as
`v0.0.10/integration@cdc18ee3`: `git diff --name-only cdc18ee3 be386d0b -- crates runtime std apps bench packages`
returns 0 files (only docs/workflow/instruction files differ).  The 0.0.9
reference `v0.0.9/integration@4df2efce` was built in an isolated source/target
directory from its own commit for baseline proof.  Historical
`v0.0.10@8a355dd6` is recorded in `inventory/baselines.json` as audit context
and was not rebuilt.

### Exact builds

| Baseline | Commit | Binary SHA-256 | Version | Build time |
| --- | --- | --- | --- | --- |
| `v0.1.0/integration@be386d0b` | `be386d0b9dade3ce6c16d885163c08ee14a66008` | `46dfcbfff2048cab34e9bdd8e7dd60f150d88ff68286583e51d8973b0ba44406` | slime 0.0.10 | 8m 07s |
| `v0.0.9/integration@4df2efce` | `4df2efce6a3bf2460334b7be55e4fafe5d6c7248` | `a8d040134b1f852127be07c3445fff560745eed36d83aa5641775b61c5f85aa8` | slime 0.0.8 (0.0.9 snapshot) | 7m 30s |

The full per-case observations are in
`bench/v010/failure-corpus/inventory/baseline_be386d0b.json` (SHA-256
`27ab1dec2dded084620c268363fb5f453504cd602cf374bc6e8b10781914707a`) and
`baseline_4df2efce.json` (SHA-256
`ba1e0fd274d1d8081502f07f4fd3461e7c04f4bf6d02f08fa068713b7c9b3929`)
(and the separate `holdout/baseline_*.json`).  The frozen public manifest hash
is `31f01748a2aeb318b438f1f33fcebc71a0f977ee0f182118622c586f00dac7fd`.

### Baseline outcome table (expected target vs observed)

| Case | v0.0.9 verdict | be386d0b verdict | Expected target and baseline observation |
| --- | --- | --- | --- |
| `supplied/move` | fail (accepted) | pass | Rejected E0404 at `move.slime:6:17` (already rejected) |
| `supplied/check-only/loop` | fail (accepted) | fail | Rejected E0404 at `loop.slime:4:30`; baseline check exits 0 with no errors |
| `supplied/check-only/entry` | fail (accepted) | fail | Rejected E0404 at `entry.slime:5:36`; baseline check exits 0 with no errors |
| `supplied/check-only/insert` | fail (accepted) | fail | Rejected E0404 at `insert.slime:6:5` and `7:5`; baseline check exits 0 with no errors |
| `supplied/sort` | pass | fail | Check exits 0; baseline E_ALIAS_CONFLICT at `sort.slime:9:32` |
| `supplied/sort-team` | pass | fail | Check exits 0 and prints `bo`; baseline E_ALIAS_CONFLICT at `sort-team.slime:7:9` |
| `supplied/decimal` | fail (same display defect) | fail | Exact shortest round-trip output on vm/jit/native; baseline prints `0.00`, `Inf`, `20.00`, native `19.995000000000001` |
| `supplied/control` | pass | pass | 42 on jit/native; VM prints E0426 before executing (documented pending S02 parity; 42 also accepted) |
| `supplied/refill` | fail (JIT `1`) | fail | 42 on jit/native; baseline JIT prints `1` |
| `supplied/controlforever` | pass | pass | 42 on jit/native; VM E0426/interim rule |
| `supplied/forever` | fail (JIT hang) | fail | 42 on jit/native; baseline JIT hangs (8 s external watchdog) |
| `supplied/http` | pass | fail | Package checks clean; baseline E0409 at `std/http.slime:1459:21` |
| `supplied/clipboard` | fail (truncates 4096/4097) | fail | 4095/4096/4097 exact UTF-8 round trip, exit 0; baseline truncates 4096/4097 to 4095 bytes, exit 1 |
| `counterparts/*` (6) | pass (6/6) | pass (6/6) | All valid controls accepted and exact output on vm/jit/native |
| `holdout/*` rejections (5) | pass 1, fail 4 | pass (3), fail (2) | Three already rejected; `loop_break_text_live_view` and `vec_index_store_view_mutate` accepted baseline |
| `holdout/*` valid twins (5) | pass (5/5) | pass (5/5) | All accepted with exact output on vm/jit/native |

### Supplied invalid programs are check-only

`run_corpus.py` enforces `kind: "check_only"`, `expected.run: null` and
`expected.final_state.executed: false` for every rejected case; self-test fails
if a rejected case declares a run or is not check-only, and `observe()` asserts
`case["expect"] == "reject"` on that path rather than invoking `slime run`.
The four supplied invalid programs (`move`, `loop`, `entry`, `insert`) were
therefore only passed to `slime check --json`; they were never executed.

### Valid counterpart per rejected pattern

| Rejected pattern | Valid counterpart | Baseline check | Baseline run output |
| --- | --- | --- | --- |
| `supplied/move` | `counterparts/move_last_use` | clean | `alpha alpha alpha alpha alpha`, `0`, `20` (vm/jit/native) |
| `supplied/check-only/loop` | `counterparts/loop_last_use` | clean | alpha text then `omega omega omega omega omega` |
| `supplied/check-only/entry` | `counterparts/entry_last_use` | clean | alpha text then `20` |
| `supplied/check-only/insert` | `counterparts/insert_last_use` | clean | alpha beta text then `41` |
| `supplied/sort` | `counterparts/sort_direct` | clean | `a 10`, `b 20`, `c 30` |
| `supplied/sort-team` | `counterparts/sort_team_local` | clean | `bo` |
| holdout 5 rejections | 5 holdout valid twins | clean | exact outputs frozen in holdout manifest |

All six public counterparts pass the starting baseline; the 144 paired move
controls in `owner_moves.rs` also pass unchanged (see commands).

### Everyday sets and exact-build measurements

`check_everyday.py --slime <baseline>` scored the frozen 40-program exam with
the be386d0b build (SHA-256
`46dfcbfff2048cab34e9bdd8e7dd60f150d88ff68286583e51d8973b0ba44406`, frozen
manifest SHA-256 `f0a90bab0a0b77ab254d1c79c61f4abd6e384de7a0ff96080c71cc192b086088`):

- `reconstructed_original_16`: 11/16 first-try all-three; failed 03, 04, 07, 10, 12.
- `new_24`: 19/24 first-try all-three; failed 33, 37, 38, 39, 40.
- Total 30/40, matching the recorded `everyday.txt` result for cdc18ee3.
- `original_16`: 0/16 present, not scored; external people check.
- No invalid tasks exist in the frozen 40-program manifest; historical invalid
  everyday inputs, if any, belong to the missing original set and are not
  invented here.

### Applicable scorecard rows

- **A01 (correctness):** captured every supplied counterexample with its exact
  expected diagnostic/span/output/final state and exact baseline verdict; 10/19
  public cases fail be386d0b by design (10 supplied mismatches; 9 pass: move,
  control, controlforever and 6 valid counterparts; with holdout it is 12
  failed / 17 passed).  Nothing here claims the repairs pass yet.
- **A02 (ownership):** 1,167 historical invalid originals listed missing by
  source (0 imported, no substitutes); 144 paired move controls preserved and
  passing (`cargo test --locked --release -p slime-cli --test owner_moves` ->
  3 passed); 4 public + 5 holdout rejected patterns each paired with a valid
  control; 100,000 generated edits are owned elsewhere (R03/R18).
- **A04 (everyday use):** original/reconstructed/new sets kept separate;
  30/40 baseline recorded per exact build; originals listed missing;
  40/40 completion belongs to L09/R19.
- **A05, A06, A08, A13, A16, A17:** not fixture-capture measurements for R02;
  no claim made here.  Baseline measurements for those rows belong to R01/R19
  and are linked to exact builds there.
- **Inherited limits:** 0.0.9 preserved untouched; no existing test, fixture or
  threshold was changed.

## Commands and results

All commands run from the worktree root on macOS ARM64.

```sh
python3 -B bench/v010/failure-corpus/run_corpus.py self-test
# OK self-test: 19 public cases, 4 rejected patterns, 10 sealed holdout cases,
# 1167 missing Linux originals listed, 40 everyday entries in 3 separate sets

python3 -B bench/v010/failure-corpus/run_corpus.py run \
  --slime <be386d0b build>
# SUMMARY 9/19 passed, 10 failed  (baseline proof: loop, entry, insert, sort,
# sort-team, decimal, refill, forever, http and clipboard fail the frozen
# target; move, control, controlforever and all 6 counterparts pass)

python3 -B bench/v010/failure-corpus/run_corpus.py run \
  --slime <be386d0b build> --holdout
# SUMMARY 17/29 passed, 12 failed (adds holdout loop_break_text_live_view and
# vec_index_store_view_mutate failures; all 5 holdout valid twins pass)

python3 -B bench/v010/failure-corpus/check_everyday.py --verify-only
# OK everyday integrity: 40 entries in separate sets (reconstructed_original_16=16, new_24=24);
# original tasks listed missing: 16

python3 -B bench/v010/failure-corpus/check_everyday.py \
  --slime <be386d0b build>
# reconstructed_original_16 11/16, new_24 19/24, original_16 missing

cargo test --locked --release -p slime-cli --test owner_moves -- --nocapture
# 3 passed; 0 failed (the 144 paired move controls)
```

Baseline `v0.0.9@4df2efce` commands/results: Built baseline `v0.0.9/integration@4df2efce` (binary SHA-256
`a8d040134b1f852127be07c3445fff560745eed36d83aa5641775b61c5f85aa8`, version
`slime 0.0.8`, build 7m 30s).  Recording all public and holdout cases against it
gave public 11/19 passed and 8 failed (move, loop, entry, insert, decimal,
refill, forever, clipboard); sort, sort-team and http passed on 0.0.9, proving
those three are 0.0.10 regressions, while the acceptance and lifetime failures
predate 0.0.10.  Holdout gave 6/10 passed, 4 failed (take_owner_live_view,
assign_owner_live_view, loop_break_text_live_view and
vec_index_store_view_mutate); all five holdout valid twins passed.  The full
observations are in `inventory/baseline_4df2efce.json` and
`holdout/baseline_4df2efce.json`.

Failing control: `supplied/check-only/loop.slime` under be386d0b exits 0 with
no diagnostics (expected E0404 at 4:30); `supplied/check-only/entry.slime` and
`supplied/check-only/insert.slime` likewise; `supplied/refill` JIT prints `1`,
`supplied/forever` JIT times out, `supplied/sort*`/`supplied/http` reject with
wrong errors, `supplied/decimal` prints `0.00`/`Inf`, `supplied/clipboard`
truncates 4096/4097.  Passing control: all six public valid counterparts and
all five holdout valid twins pass check and exact vm/jit/native output on the
same baseline; `owner_moves` passes.

## Costs

- Corpus size: 384 KiB (47 files including holdout; no large logs in Git).
- Runner self-test: 0.16 s; full public run: 18.56 s (be386d0b) and 17.10 s
  (v0.0.9) with native compilation of valid cases; holdout adds ~5 s;
  clipboard C compile 0.24 s; `check_everyday.py --verify-only`: 0.11 s.
- Production compiler/runtime size and guarded work: 0 bytes and 0% change
  (no production file touched).
- Baseline build time: 8m 07s for be386d0b; 7m 30s for v0.0.9.

## What is still not true / open checks

1. **External people check — original Linux 1,167 ownership corpus:** the
   original cases are not in the repository, reachable history or the 0.0.10
   audit bundle.  0 imported, all 1,167 listed by source in
   `inventory/linux_ownership_inventory.json`; rebuilt/generated sets are not
   substituted and must be scored separately.
2. **External people check — original 16 everyday tasks:** not present
   (`bench/v009/everyday/README.md`); 0 present, listed by source in
   `inventory/everyday_sets.json`; reconstructions stay in their own set.
3. **Holdout privacy:** the sealed holdout is committed on this work branch for
   independent review; true privacy from Git readers requires the custodian to
   relocate it out of builder workspaces before scoring.  The default public
   runner excludes it.
4. **Repairs not yet green on baseline:** R02 freezes the targets; R03/R04/R05/
   R06/R09/R11/R12 etc. own making the expected results pass.  Baseline run
   remains red by design and is recorded as the failing control.
5. **Linux/other engines:** R02 only ran macOS ARM64; Linux execution of the
   repaired corpus and the historical Linux corpus remains external/CI work.
6. **Rows A05/A06/A08/A13/A16/A17** are not measured here; A04 40/40 completion
   remains L09/R19.
7. **Independent review:** not yet performed; PR is draft.
