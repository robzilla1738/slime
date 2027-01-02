# Q06 sequence libraries

Consumer 8cbf55e4 passed its existing delta-frame control and failed for all
ten missing manifests. ab04465d supplies scratch space for gap alignment
without changing the oracle. 31cbda6e adds prefix matching, periods, adjacent
suffix overlap, inverse BWT, aligned mismatch distances, distinct counts,
minimum covers, maximal byte runs, unique spans and gapped alignment.

Darwin 27.3 arm64 with Python 3.15.3 and optimized seed 34fcce2f as SLIME.

```sh
SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_sequences_consumers.py
git ls-files 'packages/*slime.toml' | grep -v /tests/ | wc -l
python3 -B bench/v008/packages/ecosystem_audit.py --slime "$SLIME" --strict-trusted --json-out ../sequences-audit.json
python3 -B -m unittest discover -s bench/v010/q09/tests -p 'test_*py' -k inventory
python3 -B tools/spec_facts.py --write
python3 -B tools/q05/build_offline_help.py --write
```

The control, ten README examples and 70 seeded comparisons passed in 0.314 s.
The audit verified 223 manifests including 217 grant-free, 222 separate
imports and 454 tests. Top-level package count 215. Total source grew from
3,377,548 to 3,484,502 bytes including intervening media changes. Offline
manual 185,346 bytes. Both exact inventory checks failed with 223 versus 213
then passed when the count matched the independent discovery. Independent
reviews, the remaining 85 packages, fuzzing and external use are still open.
