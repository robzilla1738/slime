# Q06 · Calendar, duration and media timing

At e12148fb ten separate consumers failed while delta_frame passed.
7002c48e supplies ten grant-free libraries. The harness checks the examples
and seven sizes per package against independent references. References use Python dates and calendar lengths, exact rational sample times, era wrap arithmetic and a minute-by-minute drop-frame clock. No new dependency or trusted code is needed.

On Apple arm64 Darwin 27.3 with Python 3.15.3, Slime seed 34fcce2f and
LLVM 23.1.8, the consumer run took 0.41 seconds. The audit reported
3,590,011 bytes in 243 manifests including nested projects, 237 grant-free,
242 consumers, 494 passing tests and zero unverified trusted packages.
Counting only top-level packages gives 235. Two existing rehearsal tests
expected 233 manifests and failed before updating their exact counts in
a38889d0. Both pass after the inventory update.

```sh
export SLIME="$PWD/target/release/slime"
SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_calendars_consumers.py
git ls-files 'packages/*slime.toml' | grep -v /tests/ | wc -l
python3 -B bench/v008/packages/ecosystem_audit.py --slime "$SLIME" --strict-trusted --json-out target/calendars.json
python3 -B -m unittest discover -s bench/v010/q09/tests -p 'test_*py' -k inventory
```

The remaining 65 top-level packages, the external projects, performance,
other targets and independent reviews are open.
