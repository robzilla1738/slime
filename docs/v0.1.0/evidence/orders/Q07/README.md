# Q07 · Reconcile every inherited promise

- **Order branch:** `v0.1.0/work/Q07-reconcile-every-inherited-promise`
- **Assigned base:** `v0.1.0/integration` (pinned catalog base `6788a5b27a52cc5809d277e7c8baacfcb5461771`; current integrated candidate `706a95cc2dcc63e234681e77aa4a4ed1f7420807`)
- **Prior checkpoint:** `e0ff245041860524a6ca8317f7190471fb8db4ae`
- **Ledger snapshot:** `90d918a852323330e9482e392c556931aacedf29` (93 accepted, 47 provisional, 0 in review, 3 active, 0 held)
- **Machine:** `Darwin arm64 27.3.1`
- **Tools:** `Python 3.15.3`, `git version 2.56.1`, `gh version 2.108.0` (standard-library Python only; no Rust build or new dependencies required)
- **Release decision:** `hold` (`0` passed, `2,015` unresolved; `publication_authorized: false`)

## What changed

1. Kept `tools/traceability/catalog.py` unchanged so all **2,015** pinned base obligations keep their exact IDs, OIDs, and SHA-256 digest `a9bf08f3acc8d54f7eca91e543fb3940fd54503f59a3e494b8534eab895f6bde`.
2. Added [`tools/traceability/reconcile.py`](../../../../tools/traceability/reconcile.py):
   - Verifies base catalog completeness/digest (`2,015` records, all 28 tickets, all 13 Q07 scorecard rows, `distribution/public` unauthorized) and `issues.json` schema/owners (optionally verifying live GitHub issue bodies via `gh api`).
   - Adds a separate **95-item** supplemental boundary inventory (`imports.txt` 31, `projects.txt` 62, `R19` Windows `#[cfg(unix)]` omission 1, Issue `#6` idle-CPU note 1) without mutating the 2,015 base set.
   - Binds owning orders strictly against `plan.json` order IDs and gate IDs (fixing an initial regex bug that misclassified `A01`–`A45` scorecard gates as unclaimed work orders) and checks commit ancestry and evidence file existence at each ledger commit.
   - Detects exact Git blob OID drift on every `control` and `source` path between `6788a5b2` and the candidate commit.
   - Validates per-item candidate receipts with strict error codes rejecting dropped/mutated obligations, silent waivers, blanket suite passes (`obligation_ids` list or any reused `log_sha256` across `passed` receipts regardless of command label), duplicate `receipt_id`/obligation entries, stale candidates, short SHAs, missing evidence files, unattested control **and source** blob drift, cross-OS/mock/simulator host mismatches, missing or blank `author`, self-review, self-closed external items, non-integer or nonzero exit codes (`False`/`0.0` rejected), blank declined reasons, packaging receipts targeting `distribution/public`, and fake passes on `missing-original`, `unauthorized`, `unsupported`, or unclosed external items.
   - `verify_against_snapshot` rejects dropped/added/mutated base obligations (including pinned control/source base OIDs), dropped/added/mutated supplemental records (`owners`, `required`, `initial`, `source`, `source_oid`), and any transition to `passed`/`failed`/`declined`/`inconclusive`/`unsupported-verified` whose receipt is absent, forged, mismatched, or fails full `validate_receipts` rules.
   - `canonical_report_sha256` excludes transient live GitHub fetch metadata (`issues_audit.live_checked`, `issues_audit.live`), so offline and live-checked runs produce the same digest.
   - Separates `declined` from `trial-pending`, `verified-unsupported` from `passed`, and packaging rehearsals from public distribution.
3. Added [`tools/traceability/tests/test_traceability.py`](../../../../tools/traceability/tests/test_traceability.py) with **28** passing unit, regression, and negative-control tests.
4. Committed compact summary [`docs/v0.1.0/traceability/summary-706a95cc.json`](../../traceability/summary-706a95cc.json) (`26,315 B`, generated offline; its `canonical_report_sha256` matches the live-checked run). Full 2,015-record JSON reports (`~5.08 MB` each) stay out of Git; their canonical SHA-256 digests are recorded below.
5. Updated [`docs/v0.1.0/traceability/README.md`](../../traceability/README.md) with audited boundaries, status rules, and reproduction commands.

## Reproduce

```sh
python3 -B -c 'import sys,collections; sys.path.insert(0,"tools/traceability"); import catalog; rows=catalog.build(); print(len(rows),collections.Counter(k.split("/")[0] for k in rows)); print(catalog.digest(catalog.encode(rows)))'
python3 -B -m unittest discover -s tools/traceability/tests -v
python3 -B tools/traceability/reconcile.py \
  --candidate 6788a5b27a52cc5809d277e7c8baacfcb5461771 \
  --strict-sha \
  --ledger-ref 90d918a852323330e9482e392c556931aacedf29 \
  --summary
python3 -B tools/traceability/reconcile.py \
  --candidate 706a95cc2dcc63e234681e77aa4a4ed1f7420807 \
  --strict-sha \
  --ledger-ref 90d918a852323330e9482e392c556931aacedf29 \
  --summary-out docs/v0.1.0/traceability/summary-706a95cc.json \
  --summary
# Same candidate with live GitHub issue verification; canonical_report_sha256 must match the committed summary.
python3 -B tools/traceability/reconcile.py \
  --candidate 706a95cc2dcc63e234681e77aa4a4ed1f7420807 \
  --strict-sha \
  --ledger-ref 90d918a852323330e9482e392c556931aacedf29 \
  --check-live-issues \
  --summary
```

## Before and after

### Review return by `helium-cedar` on `6659559c` (fixed in this revision)

The independent reviewer's blind tests found these bypasses. Each now has a regression assertion in `test_traceability.py`:

| # | Bypass on `6659559c` | Fix | Regression test |
| --- | --- | --- | --- |
| 1 | `exit_code: False` / `0.0` accepted on `passed` and `verified-unsupported` (`False == 0`) | `_is_zero_int` requires `type(v) is int and v == 0` | `test_rejects_self_review_nonzero_exit_and_blank_declined_reason` |
| 2 | Same `log_sha256` reused across obligations by changing the `command` label | Duplicate `log_sha256` forbidden across all `passed` receipts regardless of command | `test_rejects_blanket_suite_pass_and_obligation_ids_list` |
| 3 | Omitted/blank `author` skipped `ERR_SELF_REVIEW` and external self-closure checks | `author` mandatory on every non-declined receipt; both checks unconditional | `test_rejects_self_review_nonzero_exit_and_blank_declined_reason` |
| 4 | `verify_against_snapshot` ignored mutated/added supplemental records, forged receipts (`missing/everyday/01 -> passed`), and unreceipted `declined` | Full supplemental key+field immutability, receipt shape/obligation/status/candidate match, blocked-category rules, and full `validate_receipts` replay | `test_rejects_unattested_source_drift_and_forged_snapshot_transitions` |
| 5 | Source blob drift ignored (`ci/01` source `tools/ci.sh` modified at `706a95cc` yet passable) | Receipts must carry `source_oid` equal to the candidate blob, and drift requires `drift_attested` + `drift_reason` (`ERR_SOURCE_DRIFT`) | `test_rejects_unattested_source_drift_and_forged_snapshot_transitions` |
| 6 | `canonical_report_sha256` differed between offline and `--check-live-issues` runs | Canonical digest excludes live fetch metadata | `test_canonical_digest_matches_with_or_without_live_issue_metadata` |

### Defect caught during Q07 self-check (gate vs. order classification)

Before fixing `_resolve_ledger_binding` to check `plan.json`'s explicit `orders` and `gates` sets instead of `^[A-Z][0-9]{2}$`:
- `gate/A01`–`gate/A45` and gate-linked tickets (`ticket/14` `A16`, `ticket/15` `A04`) were misclassified as `unclaimed` work orders.
- Counts at `706a95cc` / ledger `90d918a8`: `gate_or_doc_only=1`, `unclaimed=279` (`223` by status), `all_accepted=340` (`338` by status).

After the fix (with regression assertions in `test_ledger_acceptance_does_not_grant_blanket_pass`):
- `gate/A01`–`gate/A45` classify as `gate_or_doc_only` (`unmeasured`).
- Counts at `706a95cc` / ledger `90d918a8`: `gate_or_doc_only=86`, `unclaimed=181` (`125` by status), `all_accepted=353` (`351` by status).

### Candidate comparison at ledger `90d918a852323330e9482e392c556931aacedf29`

| Metric | Prior base `6788a5b2` | Integrated candidate `706a95cc` |
| --- | ---: | ---: |
| Base obligations (digest `a9bf08f3...`) | 2,015 | 2,015 |
| Supplemental boundary records | 95 | 95 |
| Orders whose ledger commit is NOT in candidate | 6 (`G09, P03, P06, P09, P10, X05`) | 0 |
| Control drift (`unchanged` / `modified` / `missing` / `none`) | 238 / 0 / 0 / 1,777 | 234 / 4 / 0 / 1,777 |
| Source drift (`unchanged` / `modified` / `missing` / `external`) | 1,942 / 0 / 0 / 73 | 1,518 / 424 / 0 / 73 |
| R19 Candidate 6/7/10/15 host logs present | 0 / 4 | 4 / 4 |
| Item-scoped candidate passes / unresolved | 0 / 2,015 | 0 / 2,015 |
| Canonical full report SHA-256 (offline and live-checked are identical) | `965fda0733cf71beb29ccaf9b8fa3bc79fc4804b12a467176bd2acab20b50547` | `85994e5f5f17d383b8b23bc74c40eda676ed9edef4c161a926b2c76d1e6a8931` |

### Detected drift at `706a95cc`

- **Controls modified (4):**
  - `ticket/06`: `crates/slime-math/tests/l07_raised_bar_math.rs` (`ca0d25dd9952` -> `760fdbdd2ece`)
  - `ticket/07`: `bench/v008/qualify.sh` (`87904f186431` -> `65215f3df376`)
  - `ticket/09`: `tools/dist/check-kits.sh` (`236de41e0048` -> `442ff9ab75a0`)
  - `ticket/11`: `crates/slime-cli/tests/b02_reuse_soundness.rs` (`954fccb2d8f6` -> `a46723ae8167`)
- **Sources modified (4 files, 424 records):** `AGENTS.md` (1), `bench/v008/qualify.sh` (87), `docs/v0.1.0/evidence/orders/R19/README.md` (313), `tools/ci.sh` (23).
- **Live GitHub issues checked:** `#2` (18 claims), `#3` (9), `#5` (9), `#6` (8), `#7` (19), `#8` (10) — all 6 `open` and byte-identical to `docs/v0.1.0/traceability/issues.json` (`73` claims total).

## All 28 earlier tickets at `706a95cc`

| Ticket | Title | Owners | Control | Control drift | Ledger state | Status |
| --- | --- | --- | --- | --- | --- | --- |
| `ticket/01` | Printing never erases | R11, R14, L07 | `crates/slime-lower/tests/print_parity.rs` | unchanged | `all_accepted` | `ledger-accepted-needs-candidate-run` |
| `ticket/02` | Safe automatic fixes | R14, T06 | `crates/slime-cli/tests/fix_cli.rs` | unchanged | `all_accepted` | `ledger-accepted-needs-candidate-run` |
| `ticket/03` | No silent programs | R17 | `crates/slime-cli/tests/ticket03_no_silent_programs.rs` | unchanged | `all_accepted` | `ledger-accepted-needs-candidate-run` |
| `ticket/04` | New projects | R11, L12, Q05 | `crates/slime-cli/tests/ticket04_editions.rs` | unchanged | `provisional_missed` | `provisional-missed` |
| `ticket/05` | Parallel loops | S01, S07, G03 | `crates/slime-lower/tests/s07_par_disjoint_writes.rs` | unchanged | `provisional_missed` | `provisional-missed` |
| `ticket/06` | Math and linking | R14, L07, B03 | `crates/slime-math/tests/l07_raised_bar_math.rs` | modified | `all_accepted` | `ledger-accepted-needs-candidate-run` |
| `ticket/07` | Prior release checks | R01, Q07, Q09 | `bench/v008/qualify.sh` | modified | `in_progress` | `in-progress` |
| `ticket/08` | Recording cost | T02, T03, A09 | `crates/slime-cli/tests/t02_recording_e2e.rs` | unchanged | `provisional_missed` | `provisional-missed` |
| `ticket/09` | Downloads | P08, Q09 | `tools/dist/check-kits.sh` | modified | `provisional_missed` | `provisional-missed` |
| `ticket/10` | Ownership speed | R18, L02, A17 | `crates/slime-mir/tests/passes.rs` | unchanged | `provisional_missed` | `provisional-missed` |
| `ticket/11` | Build speed | R18, B02, B05 | `crates/slime-cli/tests/b02_reuse_soundness.rs` | modified | `provisional_missed` | `provisional-missed` |
| `ticket/12` | Built-ins | R14, L09 | `crates/slime-cli/tests/builtins_table_verify.rs` | unchanged | `all_accepted` | `ledger-accepted-needs-candidate-run` |
| `ticket/13` | Ask the compiler | R13, T06 | `crates/slime-cli/tests/ticket13_context_builtins.rs` | unchanged | `all_accepted` | `ledger-accepted-needs-candidate-run` |
| `ticket/14` | Library in Slime | L09, B01, P10, A16 | `crates/slime-cli/tests/ticket14_std_builtin_impls.rs` | unchanged | `all_accepted` | `ledger-accepted-needs-candidate-run` |
| `ticket/15` | Everyday operations | L09, A04 | `crates/slime-cli/tests/ticket15_everyday_ops.rs` | unchanged | `all_accepted` | `ledger-accepted-needs-candidate-run` |
| `ticket/16` | Loop over any list | R04, L02, L09 | `crates/slime-cli/tests/ticket16_loop_any_list.rs` | unchanged | `all_accepted` | `ledger-accepted-needs-candidate-run` |
| `ticket/17` | Split into files | R06, L04, P01 | `crates/slime-cli/tests/ticket17_multifile_abi.rs` | unchanged | `all_accepted` | `ledger-accepted-needs-candidate-run` |
| `ticket/18` | Language gaps | L03, L07 | `crates/slime-cli/tests/ticket18_language_gaps.rs` | unchanged | `all_accepted` | `ledger-accepted-needs-candidate-run` |
| `ticket/19` | Errors | L05 | `crates/slime-cli/tests/ticket19_diagnostics_and_fuzz.rs` | unchanged | `all_accepted` | `ledger-accepted-needs-candidate-run` |
| `ticket/20` | Networking | R08, S03, S05 | `crates/slime-cli/tests/ticket20_net_security.rs` | unchanged | `provisional_missed` | `provisional-missed` |
| `ticket/21` | HTTP | R06, R10, S05 | `crates/slime-cli/tests/ticket21_http.rs` | unchanged | `provisional_missed` | `provisional-missed` |
| `ticket/22` | JSON | R15, L10 | `crates/slime-cli/tests/ticket22_real_json.rs` | unchanged | `all_accepted` | `ledger-accepted-needs-candidate-run` |
| `ticket/23` | C libraries | P04, P05 | `crates/slime-cli/tests/ticket23_c_interop.rs` | unchanged | `provisional_missed` | `provisional-missed` |
| `ticket/24` | Cross-compilation | P08, P09, Q04 | `crates/slime-cli/tests/ticket24_cross_compile.rs` | unchanged | `provisional_missed` | `provisional-missed` |
| `ticket/25` | 3D assets | X05 | `bench/asset_3d/verify.mjs` | unchanged | `provisional_external` | `provisional-external` |
| `ticket/26` | Everyday exam | R02, L09, A04 | `bench/v010/failure-corpus/check_everyday.py` | unchanged | `provisional_external` | `provisional-external` |
| `ticket/27` | Rust-class servers | R08, R10, S06, A07, A22 | `crates/slime-cli/tests/ticket27_net_wait.rs` | unchanged | `provisional_external` | `provisional-external` |
| `ticket/28` | Desktop windows | R12, X02, X03 | `crates/slime-cli/tests/ticket28_package.rs` | unchanged | `provisional_missed` | `provisional-missed` |

## Applicable Q07 scorecard rows

All 13 applicable rows (`A01, A03, A07, A10, A17, A18, A19, A20, A21, A22, A23, A25, A26`) are tracked individually in `summary-706a95cc.json` with their exact required and stretch text from `plan.json` and stay `unmeasured` pending item-scoped candidate receipts.

## Controls

- **Passing controls:** `28/28` tests in `tools/traceability/tests/test_traceability.py` passed (`Ran 28 tests in 21.128s`, `OK`), covering pinned catalog completeness, issue snapshot verification, deterministic canonical digests (including offline vs. live-metadata equality), gate-vs-order classification, valid single-item receipt binding, distinct `declined` handling, `verified-unsupported` refusal tracking, attested control and source drift, packaging vs. publication separation, independent external closure, and CLI `--verify-against`.
- **Failing/negative controls (each asserts exact `TraceabilityError` code or exit `2`):** dropped base/supplemental obligations, mutated base or supplemental fields, added supplemental records, silent or forged waiver transitions (including forged receipts and unreceipted `declined`), bad bundle catalog SHA, `obligation_ids` blanket lists, reused `log_sha256` across obligations with or without a changed command label, duplicate `receipt_id`/obligation entries, stale candidate commits, short SHAs, missing evidence files, unattested control drift, unattested source drift, cross-OS/mock/simulator/non-physical GPU host claims, missing prerequisites, fake passes on `missing-original`/`unauthorized`/`unsupported`/unclosed `external/*`, missing author, self-review, self-closed external items, nonzero or non-integer (`False`, `0.0`) exit codes, blank declined reasons, and packaging receipts targeting `distribution/public`.

## Cost (time and size)

- Test suite: `21.13s` (`Ran 28 tests`)
- Candidate reconciliation (`6788a5b2`, local ledger `90d918a8`): `96.55s` wall (`user 2.68s`, `sys 5.34s`)
- Candidate reconciliation (`706a95cc`, local ledger `90d918a8`, plus live GitHub issue checks): `62.90s` wall (`user 3.13s`, `sys 7.12s`)
- Full reports (outside Git): `report-6788a5b2.json` `5,083,381 B`; `report-706a95cc.json` `5,085,193 B`
- Committed summary: `docs/v0.1.0/traceability/summary-706a95cc.json` `26,315 B`

## Still open / honest gaps

- **No candidate-scoped execution receipts exist yet:** all `2,015` base obligations remain unresolved (`351` `ledger-accepted-needs-candidate-run`, `312` `historical-repair`, `282` `provisional-external`, `267` `requires-host`, `176` `provisional-missed`, `139` `unsupported`, `125` `unclaimed`, `86` `unmeasured`, `78` `in-progress`, `57` `historical-failure`, `40` `needs-hardware`, `34` `trial-pending`, `21` `ignored`, `21` `missing-original`, `15` `needs-people`, `6` `historical-gap`, `4` `needs-money`, `1` `unauthorized`).
- **21 missing originals** remain explicitly blocked (`missing/everyday/01`–`16`, `missing/linux-ownership-campaign/original-1167/*`, `missing/linux-programs`, `missing/linux-verdicts`).
- **95 supplemental boundary records** remain open (`81` `ledger-accepted-needs-candidate-run`, `12` `historical-failure` — 8 `imports.txt` + 4 `projects.txt`, `1` `ignored` Windows `#[cfg(unix)]` omission, `1` `historical-gap` Issue `#6` idle CPU note).
- **11 open `provisional-missed` tickets** (`04, 05, 08, 09, 10, 11, 20, 21, 23, 24, 28`) plus `ticket/07` (`in-progress`), `ticket/25, 26, 27` (`provisional-external`), and 13 `ledger-accepted-needs-candidate-run` tickets (`01, 02, 03, 06, 12, 13, 14, 15, 16, 17, 18, 19, 22`) require item-scoped candidate runs or downstream implementation/verification/owner decisions.
- **Public distribution (`distribution/public`)** remains `unauthorized`. Packaging checks cannot clear it.
- **Not checked in this order:** compiling or executing the 238 control tests/benchmarks across macOS, Linux, Windows, bare metal, mobile, and physical GPUs belongs to Q02/Q03/Q04/Q09/Q10 and the owning orders, not Q07's traceability reconciler.
