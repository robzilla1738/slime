# Q06 · Network packets and addresses

At d21d66e4 ten separate consumers failed while delta_frame passed.
6ee07ba6 supplies ten grant-free libraries. The harness checks the examples
and seven sizes per package against independent references. References use Python ipaddress, byte encodings, a set of received TCP bytes, and independent packet boundary calculations. No new dependency or trusted code is needed.

On Apple arm64 Darwin 27.3 with Python 3.15.3, Slime seed 34fcce2f and
LLVM 23.1.8, the consumer run took 0.35 seconds. The audit reported
3,661,502 bytes in 253 manifests including nested projects, 247 grant-free,
252 consumers, 517 passing tests and zero unverified trusted packages.
Counting only top-level packages gives 245. Two existing rehearsal tests
expected 243 manifests and failed before updating their exact counts in
3b0d31e8. Both pass after the inventory update.

```sh
export SLIME="$PWD/target/release/slime"
SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_packets_consumers.py
git ls-files 'packages/*slime.toml' | grep -v /tests/ | wc -l
python3 -B bench/v008/packages/ecosystem_audit.py --slime "$SLIME" --strict-trusted --json-out target/packets.json
python3 -B -m unittest discover -s bench/v010/q09/tests -p 'test_*py' -k inventory
```

The remaining 55 top-level packages, the external projects, performance,
other targets and independent reviews are open.
