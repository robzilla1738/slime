# Q03 Speed Lab (`bench/v010/speed_lab`)

Reproducible, tamper-evident paired benchmark suite comparing Slime native release executables against matched Rust (`rustc -C opt-level=3 -C overflow-checks=on`) whole-loop executables with zero per-element FFI.

## Files

- `lab.mjs` — shared timing, RSS, energy availability probe, paired `AB/BA` ratio statistics (`bench/lib/stats.mjs`), high-confidence regression verdict (`REGRESSION_Z = 3.54`, fail-closed `inconclusive` when host noise exceeds resolution), and log-log growth-curve fitter.
- `verify_lab.mjs` — raised-bar proof (`20/20` planted 2% slowdown caught in calibration, `0/100` false alarms on unchanged null, `20/20` compiled quadratic loop caught with `0/20` linear false alarms, plus live host `A vs A` and `A vs A+2%` honest probe).
- `run_7family.mjs` — compiles and runs all 7 paired workloads (`workloads/f1..f7`), enforces exact bit-for-bit checksum parity on every invocation, separates compile/setup/cold/steady/RSS/size/growth, marks plain arrays separately from handles/records/heap, and lists every losing family.
- `test_speed_lab.mjs` — `node --test` unit checks.

## Run

```sh
node --test bench/v010/speed_lab/test_speed_lab.mjs
node bench/v010/speed_lab/verify_lab.mjs --out /tmp/q03-lab.json
node bench/v010/speed_lab/run_7family.mjs --slime "$SLIME" --blocks 6 --warmup 1 --out /tmp/q03-7fam.json
```
