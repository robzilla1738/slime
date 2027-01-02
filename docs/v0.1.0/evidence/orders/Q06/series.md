# Q06 · Series libraries

At c0403a52 the existing radix sort client passed and ten new clients failed because their libraries were absent. At 2e80a746 the ten library packages implement as-of matching, autocorrelation, delta frames, dense ranking, integer FIR filtering, reversible Haar lifting, peak prominence, rolling bounds, session grouping and sliding order statistics. These functions use client-provided storage, require no grants and contain no trusted blocks.

Darwin 27.3 arm64, Python 3.15, Slime 0.0.10 from 34fcce2f. Set SLIME to the absolute path to the executable.

```sh
SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_series_consumers.py
python3 -B bench/v008/packages/ecosystem_audit.py --slime "$SLIME" --strict-trusted --json-out ../jan-series.json
git diff --name-only c0403a52..2e80a746 | grep src/lib.slime | xargs wc -c
python3 -B -m unittest discover -s bench/v010/q09/tests -p 'test_*py' -k inventory
python3 -B tools/spec_facts.py --check
python3 -B tools/q05/build_offline_help.py --check
```

All ten README examples and 70 seeded Python comparisons over lengths 1 through 97 passed in 0.24 seconds. The added source including tests totals 16,890 bytes. The branch audit passed all 121 manifests and all 120 consumer imports. It ran 228 tests across 118 packages and counted 115 grant-free packages. Both independent inventories failed at the previous count of 111. Commit 0ee58598 raises both exact expectations to 121, which passed.

This evidence covers this branch. Other targets, scale and throughput, fuller fuzzing and review across platforms, the 300 useful packages with 200 grant-free, independent external projects and maintainer evidence remain open.
