# Planning and sequence libraries

Ten missing-package failures and a passing delta-frame control at 0c46d286. Implementation ad528595 adds interval coloring, weighted interval selection, single-use knapsack, exact change, minimum ordered batch capacity, increasing subsequences, stock span, inversion counts, histogram rectangles and maximum-sum ranges.

macOS 27.3 arm64, Python 3.15.3 and the optimized Slime 34fcce2f seed for SLIME.

```sh
SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_planning_consumers.py
python3 -B bench/v008/packages/ecosystem_audit.py --slime "$SLIME" --strict-trusted --json-out ../plan-audit.json
python3 -B -m unittest discover -s bench/v010/q09/tests -p 'test_*py' -k inventory
python3 -B tools/spec_facts.py --write
python3 -B tools/q05/build_offline_help.py --write
```

All ten README clients and 70 seeded differential cases passed in 0.264 seconds. The branch has 151 checked and verified manifests, including 145 grant-free entries, 150 library imports and 289 package tests. Total audited source grew from 2,244,013 to 2,258,852 bytes. Both inventory checks reported 151 against the previous 141. The raised exact counts pass. The generated catalog has 143 top-level entries and the offline book is 179,440 bytes.

Independent clients and review, additional growth and fuzz runs, the 300 useful and 200 grant-free package requirements, external use, maintainers and target qualification remain separate.
