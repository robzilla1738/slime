# Numerical estimation, interpolation and filters

Proof 9744d67d recorded twelve missing packages and a passing delta frame consumer. Commit 679378c9 implements tridiagonal solution, nondecreasing least squares, line fitting, polynomial value and derivative, Holt forecasting, scalar Kalman filtering, dynamic time warping, irregular trapezoids, natural cubic splines, sample quantiles, tie-adjusted rank correlation and Hampel filtering. Commit f9d11f87 updates the two inventory assertions after both reported 173 against 161. Commit 59a8254c synchronizes the generated docs with staging.

macOS 27.3 arm64, Python 3.15.3 and optimized seed 34fcce2f as SLIME.

```sh
SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_numerics_consumers.py
python3 -B bench/v008/packages/ecosystem_audit.py --slime "$SLIME" --strict-trusted --json-out ../num-audit.json
python3 -B -m unittest discover -s bench/v010/q09/tests -p 'test_*py' -k inventory
python3 -B tools/spec_facts.py --check
python3 -B tools/q05/build_offline_help.py --check
```

Twelve README examples and 84 seeded cases passed in 0.31 seconds. The consumers use exact fractions, exhaustive minimization, independent recurrence relations and Python statistics. Both inventory tests passed. Before staging sync, 173 manifests passed checking and verification including 167 without grants, with 172 imports and 333 tests. Audited package source increased from 2,284,250 to 2,308,733 bytes. The synchronized catalog and offline help pass at 165 top-level packages and 275 diagnostic entries.

Independent consumers, attacks, cross-target verification, broader growth and fuzz measurements, external adoption and original package totals remain separate requirements.

At c3aa30e0 unit-spaced samples just above 2^52 made the mean round onto the new sample, incorrectly reporting zero variance. At a7f8a269 both coordinates are translated by the first observation before accumulating moments. The exact line in both orders and the two existing cases pass. All independent reference consumers pass again in 0.28 seconds. Same machine and seed.

```sh
"$SLIME" test packages/linear_fit --offline --no-record
SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_numerics_consumers.py
```
