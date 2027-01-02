# Q06 · 300 top-level libraries

At 1c001f34 the combined tree has 300 top-level package manifests.
All 300 passed offline check, verification, a separate import and their
618 local tests. 296 require no grants. Eight nested manifests are
excluded from those totals. The final 55 libraries have separate
[statistics](discrete.md), [audio and images](media-packages.md),
[formats](media-formats.md) and [streams](streams.md) client evidence.
Each group also has independent edge cases and docs-only consumers.

The wider audit checked 308 manifests, 307 library imports and 629
tests in 305 packages. Three nested dataframe examples contain no
tests. All 308 have licenses, READMEs and Slime compatibility entries.
The single trusted package is nested hal/mmio and has a passing test.
The audit reports 3,793,064 source bytes and 85,394 source lines.
The full JSON SHA-256 is
`739f7c1a185de7f2824bfcc8b0c25b57c6f89a39f779ab4a4d7f588386da6fd9`.

Inventory checks initially failed on 308 actual versus 268 expected.
5ad466c0 refreshes the reference and 192,110-byte offline manual.
b680d8f7 keeps both exact inventory checks and requires all 308.
Both now pass (0.73 s). Apple silicon, Darwin 27.3, Slime 34fcce2f,
LLVM 23.1.8 and Python 3.15.3. Use a fresh audit output directory.

```sh
export SLIME_BIN="$PWD/target/release/slime"
mkdir -p target
python3 -B bench/v008/packages/ecosystem_audit.py --slime "$SLIME_BIN" --strict-trusted --json-out target/full300.json
shasum -a 256 target/full300.json
python3 -B - <<'PY'
import json
from pathlib import Path
data = json.loads(Path('target/full300.json').read_text())
top = [p for p in data['packages'] if p['path'].count('/') == 1]
assert len(top) == len({p['name'] for p in top}) == 300
assert all(p['consumer_ok'] and p['imported_symbol'] and p['check_ok']
           and p['verify_ok'] and p['test_ok'] and p['tests_executed'] for p in top)
assert sum(p['grant_free'] for p in top) == 296
assert sum(p['tests_executed'] for p in top) == 618
assert not any(data['failures'].values())
PY
python3 -B tools/spec_facts.py --write
python3 -B tools/q05/build_offline_help.py --write
python3 -B -m unittest discover -s bench/v010/q09/tests -p 'test_*py' -k inventory
for batch in discrete media_pkgs media_formats streams; do
    for review in docs edges; do
        python3 -B "bench/v008/packages/tests/test_review_${batch}_${review}.py"
    done
done
```

This is a local package-count milestone. Full per-target growth and
fuzz coverage, independent review coverage across older packages,
downgrade checks, footprint qualification and five independently
maintained projects with permission remain open. Preserve Q06's
provisional status.
