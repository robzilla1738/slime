# Compression transforms and binary codes

At 0cb6f681 the delta frame client passed and all ten requested packages
were absent. Commit d1b8e4c6 implements the Burrows-Wheeler transform,
record shuffling, bit planes, prefix blocks, zero runs, sliding window
LZSS, grouped variable integers, Elias gamma coding, Rice coding and
delta-coded PCM. They all use caller buffers. The block sorter uses
one workspace index per byte and is intended for small blocks.

Darwin 27.3 arm64, Python 3.15.3, optimized Slime 34fcce2f as SLIME.

```sh
SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_compression_consumers.py
python3 -B bench/v008/packages/ecosystem_audit.py --slime "$SLIME" --strict-trusted --json-out ../compression-audit.json
git ls-files 'packages/*slime.toml' | grep -v /tests/ | wc -l
python3 -B -m unittest discover -s bench/v010/q09/tests -p 'test_*py' -k inventory
python3 -B tools/spec_facts.py --write
python3 -B tools/q05/build_offline_help.py --write
```

The ten README clients, control and 70 generated comparisons with Python
passed in 0.285 seconds. The audit verified 193 manifests, 187 grant-free,
192 library imports and 392 tests. Audited source grew from 3208838 to
3286607 bytes across all intervening changes. Both exact inventory tests
failed at 193 versus 183 before 6965d050 and passed after the count
increase. The top-level catalog contains 185 packages. Offline help is
182949 bytes. Independent clients, fuzzing, growth, maintainers, use by
external projects and the 300 useful and 200 grant-free targets remain open.
