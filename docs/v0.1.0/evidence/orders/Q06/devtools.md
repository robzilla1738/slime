# Developer tool clients

At 1f9f95fb the existing delta frame example ran and the ten new consumers failed on missing manifests. Implementation 226130e2 adds ten libraries for source maps, Unix permissions, shell arguments, JSON Pointer tokens, XML escaping, Git headers, firmware records, terminal output, binary inspection and incremental Adler-32. Documentation 574e094c and inventory 338b1d16 use the resulting package catalog.

macOS 27.3 arm64, Python 3.15.3 and optimized seed 34fcce2f as SLIME.

```sh
SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_devtools_consumers.py
python3 -B bench/v008/packages/ecosystem_audit.py --slime "$SLIME" --strict-trusted --json-out ../devtools-audit.json
git ls-files 'packages/*slime.toml' | grep -v /tests/ | wc -l
python3 -B -m unittest discover -s bench/v010/q09/tests -p 'test_*py' -k inventory
python3 -B tools/spec_facts.py --check
python3 -B tools/q05/build_offline_help.py --check
```

The ten examples and 70 seeded cases passed in 0.227 seconds plus the existing control. New Slime sources total 19,723 bytes. All 183 non-fixture manifests checked and verified, including 177 grant-free. All 182 library imports and 370 package tests passed. No unverified trusted package. Both Q09 tests first failed at 183 versus 173, then passed with the independently counted 183. Generated docs agree on 175 top-level packages.

These results cover local execution. Independent readers and adversarial tests, other targets, full growth and fuzz qualification, 300 libraries, external projects and maintainer commitments remain separate.
