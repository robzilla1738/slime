# PCM, waveform and sensor processing

At 7b60abb9 the delta-frame control passed and ten external clients failed
for missing libraries. Implementation 865d017d adds Q15 mixing, signed PCM24,
multiresolution peak extraction, linear rate conversion, a hold gate,
reversible stereo lifting, hysteresis triggers, pulse-distance decoding,
digital debouncing and a DC blocker. All use caller-owned buffers.
Linear interpolation does not perform anti-aliasing.

Darwin 27.3 arm64, Python 3.15.3 and optimized Slime 34fcce2f as SLIME.

```sh
SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_signal_consumers.py
python3 -B bench/v008/packages/ecosystem_audit.py --slime "$SLIME" --strict-trusted --json-out ../signal-audit.json
git ls-files 'packages/*slime.toml' | grep -v /tests/ | wc -l
python3 -B -m unittest discover -s bench/v010/q09/tests -p 'test_*py' -k inventory
python3 -B tools/spec_facts.py --write
python3 -B tools/q05/build_offline_help.py --write
```

The ten README clients, control and 70 independent reference cases passed
in 0.239 seconds. The audit checked and verified 203 manifests, 197 without
grants, with 202 library imports and 412 passing tests. Total audited
source grew from 3286607 to 3316146 bytes. Both inventory tests failed
at 203 against 193. The exact expectations increased separately and passed.
The top-level catalog contains 195 packages. Offline manual 183742 bytes.
Independent review, broader fuzzing, maintainer and external use evidence,
300 useful packages and 200 without grants remain open.
