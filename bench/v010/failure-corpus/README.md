# Slime v0.1.0 failure corpus (R02)

This directory freezes the reproduced failures from the 0.0.10 audit as data:
the supplied reproductions, a valid counterpart for every rejected pattern,
the baseline each counterexample fails on, the missing-source inventory for the
historical Linux 1,167-case ownership corpus, and the separated everyday sets.

It is fixture data and a runner.  It does not change the compiler and does not
replace missing original cases with generated ones.

## Layout

| Path | What it holds |
| --- | --- |
| `manifest.json` | Frozen cases: id, source, sha256, expected diagnostic/span, expected output, final state, baseline verdicts |
| `cases/supplied/` | Byte-for-byte copies of the 14 reproduction files supplied in `docs/v0.1.0/evidence/0.0.10/` |
| `cases/counterparts/` | Valid controls accepted on the starting baseline, one per rejected supplied pattern |
| `inventory/linux_ownership_inventory.json` | The earlier Linux 1,167-case corpus: reported counts, missing-by-source list, duplicate analysis |
| `inventory/everyday_sets.json` | Frozen everyday sets split into `reconstructed_original_16` and `new_24`; missing originals listed by source |
| `inventory/baselines.json` | Exact commits and build provenance for every baseline measurement |
| `inventory/baseline_*.json` | Observed results for each built baseline |
| `inventory/duplicates.json` | Deduplicated fixture hashes, duplicate relationships, and the preserved 144 paired move controls |
| `holdout/` | Separate sealed private holdout (`--holdout` only; never in public counts) |
| `run_corpus.py` | `self-test`, `run`, and `record` commands |
| `check_everyday.py` | Frozen everyday integrity check and per-set scoring |
| `SHA256SUMS` | Seal over the public frozen data files |

## Frozen results and baseline proof

Every case records the exact build it was checked against.  The two built
baselines are `v0.1.0/integration@be386d0b` (compiler-identical to
`v0.0.10/integration@cdc18ee3`) and `v0.0.9/integration@4df2efce`.  The 0.0.10
audit recorded `v0.0.10@8a355dd6` as an earlier candidate and its Linux
measurements; that baseline is listed as historical context and was not rebuilt.

The exact per-case baseline table lives in `manifest.json` and
`inventory/baseline_*.json`.  Summary:

| Counterexample | v0.0.9 (4df2efce) | v0.1.0 starting baseline (be386d0b) | Expected target |
| --- | --- | --- | --- |
| `supplied/move` | fail (accepted) | pass (E0404 at 6:17) | Reject E0404 at `move.slime:6:17` |
| `supplied/check-only/loop` | fail (accepted) | fail (accepted) | Reject E0404 at `loop.slime:4:30` |
| `supplied/check-only/entry` | fail (accepted) | fail (accepted) | Reject E0404 at `entry.slime:5:36` |
| `supplied/check-only/insert` | fail (accepted) | fail (accepted) | Reject E0404 at `insert.slime:6:5` and `7:5` |
| `supplied/sort` | pass | fail (E_ALIAS_CONFLICT at 9:32) | Check exits 0 |
| `supplied/sort-team` | pass | fail (E_ALIAS_CONFLICT at 7:9) | Check exits 0, prints `bo` |
| `supplied/decimal` | fail | fail | Shortest round-trip output on all engines |
| `supplied/control` | pass | pass | 42 on jit/native; VM E0426 interim rule |
| `supplied/refill` | fail (JIT `1`) | fail (JIT `1`) | 42 on jit/native; VM E0426 interim rule |
| `supplied/controlforever` | pass | pass | 42 on jit/native; VM E0426 interim rule |
| `supplied/forever` | fail (JIT hang) | fail (JIT hang) | 42 on jit/native; VM E0426 interim rule |
| `supplied/http` | pass | fail (E0409 at `std/http.slime:1459:21`) | Package check exits 0 |
| `supplied/clipboard` | fail | fail | 4095/4096/4097 exact, exit 0 |
| `counterparts/*` (6) | pass (6/6) | pass (6/6) | Accepted, exact output on vm/jit/native |
| `holdout` rejections (5) | pass 1, fail 4 | pass 3, fail 2 | Rejected for the frozen reason/span |
| `holdout` valid twins (5) | pass (5/5) | pass (5/5) | Accepted, exact output on vm/jit/native |

### Invalid programs are check-only

Every case whose expected outcome is rejection has `kind: "check_only"`,
`expected.run: null`, and `expected.final_state.executed: false`.  The runner
never executes those files: it only invokes `slime check --json` on an isolated
copy.  Each rejected pattern has at least one valid counterpart whose expected
result is acceptance (and, where it has `main`, exact output on all three
engines).

### Frozen expected fields

For each case the manifest freezes:

- **Diagnostic and span**: error severity, code, source file, primary span
  (`start_byte`, `end_byte`, `start_line`, `start_col`, `end_line`, `end_col`),
  and message or required message terms.
- **Output**: exact stdout for accepted runs (the decimal reproduction freezes
  the shortest round-trip contract and requires identical text on VM, JIT and
  native).
- **Final state**: process exit status, unchanged isolated working directory,
  and for the native clipboard harness the compiled executable's exact lines
  and exit status.

## Missing originals (external people check)

- The historical Linux 1,167-case ownership corpus is not present in this
  repository, its reachable history or the 0.0.10 audit bundle.  The audit
  reports 1,124 rejected and 43 missed (39 stored views, 4 other transfers).
  All 1,167 are listed by source in `inventory/linux_ownership_inventory.json`;
  0 are counted as imported and none may be silently replaced by generated
  cases.  Rebuilt sets are labelled and scored separately.
- The original 16 everyday tasks are not in this repository (README at
  `bench/v009/everyday/README.md`).  Entries 01-16 are reconstructions and stay
  in `reconstructed_original_16`; entries 17-40 stay in `new_24`.  The missing
  16 originals are listed by source in `inventory/everyday_sets.json`; the
  historical 30/40 result belongs to the forty-program corpus, not to the
  originals.

## Private holdout

`holdout/` is a separate sealed set of unseen ownership pairs.  It is never
merged into public counts and is loaded only with `--holdout`.  The custodian
is the independent reviewer/project owner; implementation agents must not read
it.  See `holdout/README.md` for the custody rule and its Git-visibility limit.

## Commands

```sh
python3 -B bench/v010/failure-corpus/run_corpus.py self-test
python3 -B bench/v010/failure-corpus/run_corpus.py run --slime target/release/slime
python3 -B bench/v010/failure-corpus/run_corpus.py run --slime target/release/slime --holdout
python3 -B bench/v010/failure-corpus/check_everyday.py --verify-only
python3 -B bench/v010/failure-corpus/check_everyday.py --slime target/release/slime
```

The frozen corpus is not edited to make a candidate pass.  A genuine contract
change requires its own reviewed change with evidence and a new seal.
