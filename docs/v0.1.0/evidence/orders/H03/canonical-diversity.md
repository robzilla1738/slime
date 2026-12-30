# H03 canonical generated-program diversity

Independent review found that the previous uniqueness audit hashed a
no-op `__core_seed` wrapper. That made all 1,100,000 wrapped texts unique
by construction, even when the generated body repeated. In the failing
control, seeds 0–19,999 produced 20,000 different wrapped texts but only
19,774 different bodies. The backend comparisons themselves were unaffected.

At `5a8c1795`, `generate.canonical_source` validates and removes only
that trace wrapper before rendering. The audit counts value and trap
bodies separately. `campaign.py` requires at least one million distinct
nontrapping bodies in addition to complete interpreter and four-engine
coverage; a wrapper-only report now fails. The full canonical audit on an
Apple M5 Max, macOS 27.3.1, Python 3.15.3 took 31.888 seconds with two
workers:

| Kind | Executions | Distinct bodies | Duplicates |
| --- | ---: | ---: | ---: |
| Nontrapping value | 1,034,302 | **1,033,009** | 1,293 |
| Dynamic trap | 65,698 | 20,322 | 45,376 |
| All | 1,100,000 | 1,053,331 | 46,669 |

No digest appeared in both value and trap sets. Most repeats were trap
programs. This audit establishes distinct syntax after removing the
known no-op marker; it does not claim distinct runtime behavior for every
body. The [full campaign](results/post-sync-campaign.json) reconciles all
440 backend blocks with this audit and the interpreter. It records
1,034,302 exact value matches per engine; [Lean](results/post-sync-lean.json)
matched 1,029 of 1,029 evaluator cases. The independent reviewer also
committed three new controls in
`formal/semantics/tests/test_canonical_uniqueness_review.py` after pulling
`5a8c1795`.

Run from the H03 checkout:

```sh
python3 -B -m unittest discover -s formal/semantics/tests -p 'test_*.py'
python3 -B formal/semantics/runner.py uniqueness --count 1100000 \
  --workers 2 --json-out target/h03/post-sync-full-10/uniqueness.json
python3 -B formal/semantics/campaign.py \
  --blocks target/h03/post-sync-full-10/blocks \
  --interpreter target/h03/post-sync-full-10/interp.json \
  --unique target/h03/post-sync-full-10/uniqueness.json \
  --slime target/release/slime \
  --json-out target/h03/post-sync-full-10/campaign.json
```

The first command passed 34 author tests after the repair. The campaign
command passed after all 440 blocks completed. The report remains
reproducible from seed 0 and the committed generator, independent of the
original reviewer process. The archived blocks can be reconciled without
rerunning the backends:

```sh
mkdir -p target/h03/archived-check
tar -xzf docs/v0.1.0/evidence/orders/H03/results/post-sync-blocks.tar.gz \
  -C target/h03/archived-check
python3 -B formal/semantics/campaign.py \
  --blocks target/h03/archived-check/blocks \
  --interpreter docs/v0.1.0/evidence/orders/H03/results/post-sync-interp.json \
  --unique docs/v0.1.0/evidence/orders/H03/results/post-sync-uniqueness.json \
  --slime target/release/slime \
  --json-out target/h03/archived-check/reconciled.json
```
