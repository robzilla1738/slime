# Q06 · Exact geometry and paths

At 916669f5 ten separate consumers failed while delta_frame passed.
12784cf9 supplies ten grant-free libraries. The harness checks the examples
and seven sizes per package against independent references. It uses a
monotone chain for the hull, rational crossings for ray traversal, grid cell
enumeration for union area and memoized path alignment for discrete Fréchet.
No new dependency or trusted code is needed.

On Apple arm64 Darwin 27.3 with Python 3.15.3, Slime seed 34fcce2f and
LLVM 23.1.8, the consumer run took 0.28 seconds. The audit reported
3,566,315 bytes in 233 manifests including nested projects, 227 grant-free,
232 consumers, 474 passing tests and zero unverified trusted packages.
Counting only top-level packages gives 225. Two existing rehearsal tests
expected 223 manifests and failed before updating their exact counts in
21f45ae2. Both pass after the inventory update.

```sh
export SLIME="$PWD/target/release/slime"
SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_geometry_consumers.py
git ls-files 'packages/*slime.toml' | grep -v /tests/ | wc -l
python3 -B bench/v008/packages/ecosystem_audit.py --slime "$SLIME" --strict-trusted --json-out target/geometry.json
python3 -B -m unittest discover -s bench/v010/q09/tests -p 'test_*py' -k inventory
```

The remaining 75 top-level packages, the external projects, performance,
other targets and independent reviews are open.
