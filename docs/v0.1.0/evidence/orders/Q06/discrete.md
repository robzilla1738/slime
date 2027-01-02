# Q06 · Integer arithmetic and statistics

At 76765f6f fifteen separate consumers failed while delta_frame passed.
a7f288c5 supplies fifteen grant-free libraries. The harness checks the examples
and seven sizes per package against independent references. References use exact fractions, integer square roots, binomial coefficients, explicit pairs and sorted observations. No new dependency or trusted code is needed.

On Apple arm64 Darwin 27.3 with Python 3.15.3, Slime seed 34fcce2f and
LLVM 23.1.8, the consumer run took 0.407 seconds. The audit reported
3,716,586 bytes in 268 manifests including nested projects, 262 grant-free,
267 consumers, 549 passing tests and zero unverified trusted packages.
Counting only top-level packages gives 260. Two existing rehearsal tests
expected 253 manifests and failed before updating their exact counts in
d046c037. Both pass after the inventory update.

```sh
export SLIME="$PWD/target/release/slime"
SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_discrete_consumers.py
git ls-files 'packages/*slime.toml' | grep -v /tests/ | wc -l
python3 -B bench/v008/packages/ecosystem_audit.py --slime "$SLIME" --strict-trusted --json-out target/discrete.json
python3 -B -m unittest discover -s bench/v010/q09/tests -p 'test_*py' -k inventory
```

The remaining 40 top-level packages, the external projects, performance,
other targets and independent reviews are open.
