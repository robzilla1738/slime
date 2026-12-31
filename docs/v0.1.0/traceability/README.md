# Q07 inherited obligation traceability

This directory tracks every inherited Slime obligation pinned from integration
`6788a5b27a52cc5809d277e7c8baacfcb5461771` without dropping, renaming, or
blanket-passing any item.

## Files

| Path | Role |
| --- | --- |
| [`tools/traceability/catalog.py`](../../../tools/traceability/catalog.py) | Pinned extractor producing 2,015 base obligations (`sha256: a9bf08f3acc8d54f7eca91e543fb3940fd54503f59a3e494b8534eab895f6bde`). |
| [`tools/traceability/reconcile.py`](../../../tools/traceability/reconcile.py) | Candidate reconciler, drift detector, supplemental boundary inventory (95 records), ledger binder, and strict per-item receipt validator. |
| [`tools/traceability/tests/test_traceability.py`](../../../tools/traceability/tests/test_traceability.py) | 28 unit, regression, and negative-control tests. |
| [`issues.json`](issues.json) | Pinned snapshot of the 6 GitHub issues (`#2, #3, #5, #6, #7, #8`) and 73 routed claims. Verified live on 2026-12-31 (`state`, `updated_at`, and `body_sha256` match all 6). |
| [`summary-706a95cc.json`](summary-706a95cc.json) | Compact committed summary for `v0.1.0/integration` candidate `706a95cc2dcc63e234681e77aa4a4ed1f7420807` against ledger `90d918a852323330e9482e392c556931aacedf29` (full report digest recorded inside). |
| [`docs/v0.1.0/evidence/orders/Q07/README.md`](../evidence/orders/Q07/README.md) | Q07 order evidence page with exact commands, before/after results, costs, and open gaps. |

## Boundary audit

- **Base catalog (`catalog.py`)**: 2,015 obligations across 33 prefixes, including all 28 audited tickets (`ticket/01`–`ticket/28`), 45 scorecard gates (`gate/A01`–`gate/A45`), 177 orders (`order/*`), 59 external checks (`external/*`), 427 coverage items (`coverage/*`), 73 GitHub issue claims (`issue/*`), 312 Windows repairs (`windows/*`), 377 target capabilities (`capability/*`), 29 targets (`target/*`), 21 missing originals (`missing/*`), and `distribution/public`. Keep `BASE = 6788a5b2...` pinned locally so blob OIDs remain verifiable.
- **Supplemental audit (`reconcile.py::supplemental`)**: 95 additional boundary records kept separate from the 2,015 base count so base digests never drift:
  - 31 stdlib import checks from `docs/v0.1.0/evidence/0.0.10/imports.txt` (8 historical failures: `a11y`, `http`, `map`, `option`, `result`, `set`, `str`, `vec`).
  - 62 offline source project checks from `docs/v0.1.0/evidence/0.0.10/projects.txt` (4 historical lock failures: `globe`, `pedestal`, `story`, `stream_parser`).
  - 1 Windows `#[cfg(unix)]` omission from `docs/v0.1.0/evidence/orders/R19/README.md#L491` (`linked_dynamic_symbols_survive_stripping_without_duplicate_charges`).
  - 1 unfixed Issue `#6` note (`supp/issue-note/6/idle-cpu`, desktop template idle redraw).
- **Packaging vs. publication**: Local packaging rehearsals (`ticket/09`, `order/B05`, `order/P08`, `order/Q09`, `external/P08/*`, `external/B05/*`, `target/*`) never satisfy `distribution/public`, which stays `unauthorized` until the project owner separately authorizes release or publication.

## Status rules

No ledger acceptance, historical pass, or blanket suite run marks an obligation `passed`.

- `passed`: valid item-scoped receipt bound to the exact candidate 40-hex commit, matching host profile, matching `control_oid` and `source_oid` (or attested drift), existing evidence file, unique 64-hex `log_sha256`, integer `exit_code == 0`, ISO-8601 UTC timestamp, named author, and an independent reviewer.
- `ledger-accepted-needs-candidate-run`: every owning work order is `accepted` in the ledger, but no item-scoped receipt has run on the candidate commit.
- `provisional-missed` / `provisional-external`: at least one owning order is `provisional` in the ledger (missed targets stay distinct from external-only checks).
- `in-review` / `in-progress` / `unclaimed` / `unmeasured`: reflects open order or gate/doc-only state without inventing passes.
- `declined`: explicit declined trial with `reason` and `decided_by`; distinct from `trial-pending` and `passed`.
- `unsupported` / `unsupported-verified`: descriptor-disabled or planned targets; verified refusal keeps the target unsupported rather than enabled.
- `missing-original`: original input or per-item verdict list is absent (`missing/*`, 21 records); stays blocked until supplied or decided by the owner.
- `unauthorized`: `distribution/public`; blocked until separate owner authorization.

## Reproduce

```sh
python3 -B -m unittest discover -s tools/traceability/tests -v
python3 -B tools/traceability/reconcile.py \
  --candidate 706a95cc2dcc63e234681e77aa4a4ed1f7420807 \
  --strict-sha \
  --ledger-ref 90d918a852323330e9482e392c556931aacedf29 \
  --check-live-issues \
  --summary
```
