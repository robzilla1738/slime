# Relational operations, sparse matrices and apportionment

At a757f4c7 the delta-frame control passed and all ten new package imports failed.
Commit 5dbe36b7 supplies the sort client's missing scratch declaration.
Implementation cf28d94b adds stable outer and window joins, grouped sums,
nearest fill, stable two-key ordering, contingency tables, sparse transpose,
largest-remainder allocation, partition ranks and active interval counts.
All ten use caller-owned buffers and have no grants or dependencies.

On Darwin 27.3 arm64 with Python 3.15.3 and optimized Slime 34fcce2f as SLIME.

```sh
SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_relations_consumers.py
git ls-files 'packages/*slime.toml' | grep -v /tests/ | wc -l
python3 -B bench/v008/packages/ecosystem_audit.py --slime "$SLIME" --strict-trusted --json-out ../relations-audit.json
python3 -B -m unittest discover -s bench/v010/q09/tests -p 'test_*py' -k inventory
python3 -B tools/spec_facts.py --write
python3 -B tools/q05/build_offline_help.py --write
```

The control, ten examples and 70 seeded reference comparisons passed in
0.207 seconds. The audit checked and verified 213 manifests, 207 without
grants, with 212 imports and 432 passing tests. The 205 top-level packages
include more recent media work, so the audited growth from 3316146 to
3377548 bytes includes those changes too. Offline manual 184537 bytes.
The two inventory tests first failed at 213 versus 203 and passed after
the exact counts were updated separately. The 300-package target,
independent reviews, larger fuzz campaigns and external projects remain open.
