# Q03 · Benchmark fair competitors

- **Work order:** `docs/v0.1.0/work/Q03.md`
- **Branch:** `v0.1.0/work/Q03-benchmark-fair-competitors`
- **Base branch:** `v0.1.0/integration` (`60b55323d5afdb85c833781dac075df5acc76605`)
- **Applicable scorecard rows:** `A01`, `A03`, `A07`, `A10`, `A17`, `A18`, `A19`, `A20`, `A21`, `A22`, `A23`, `A25`, `A26`, `A33`, `A40` (quiet-host & release-wide qualification remain open)
- **Host / toolchain (busy swarm host — disclosed):**
  - `Darwin 27.3.0 arm64`, 18 CPUs (`loadavg` `[37.45, 35.76, 37.64]` during `verify_lab.mjs`; `[12.82, 24.17, 31.78]` during `run_7family.mjs`)
  - `slime 0.0.10` release (`sha256: e28d2755852fdbc3450aee554d44732221a35d0172abea0693eabeae393e8613`, built from `60b55323`)
  - `rustc 1.100.1 (20ddd0171 2026-11-25)` (`--edition=2021 -C opt-level=3 -C overflow-checks=on`)
  - `Homebrew clang version 23.1.8`
  - `node v26.15.1`, `Python 3.15.3`, `go 1.27.5`
  - Blood v0.0.22: **not cached locally** (offline mode; no external binary downloaded per `AGENTS.md`). Exact pinned reproduction command is in `docs/v0.1.0/evidence/orders/P06/README.md` (tarball SHA-256 `c25990eff1787df0a1be04a66173f5f46c32d0c9c90766ec3b28a70d6f17d5c4`).

## Deliverables

1. **Speed lab (`bench/v010/speed_lab/`):**
   - `lab.mjs` — reuses `bench/lib/stats.mjs` (`balancedBlockOrder`, `bootstrapPairedRatioCI`, `extractPairedBlockRatios`, `quantileType7`, `summarizeSeries`); tracks compile time, setup/cold/steady runtime separately, `/usr/bin/time -l` peak RSS, binary bytes, honest energy availability (`available: false`), log-log growth-curve fitting (`fitGrowthCurve`), and high-confidence paired `AB/BA` regression verdicts (`studentTCrit9996(df)`, `REGRESSION_Z = 3.5401` for `df > 120`, fail-closed `inconclusive` unless the CI excludes `1.0` past `±minEffect` or sits within `[1 - maxHalfWidth, 1 + maxHalfWidth]` containing `1.0`).
   - `verify_lab.mjs` — raised-bar attack proof (`20/20` planted 2% slowdown calibration, `0/100` unchanged false alarms, `20/20` compiled native quadratic loop attack with `0/20` linear false alarms, plus honest live host `A vs A` and `A vs A+2%` probes).
   - `run_7family.mjs` + `workloads/f1..f7.{slime,rs}` — 7 complete whole-loop paired Slime vs Rust programs with zero per-element FFI, matched overflow checking (`-C overflow-checks=on`), exact bit-for-bit checksum parity on every invocation, plain arrays explicitly separated from handle/record/heap layouts, and every losing family reported.
   - `test_speed_lab.mjs` — `node --test` unit suite (`4/4`).
2. **Existing peer checks verified cleanly:**
   - `bench/v008/peers/dispatch.py` + `--verify` + `controls.py` (matched C ABI correctness check + relocation & tamper rejections).
   - `bench/v03/test_evaluator.mjs`, `test_generators.mjs`, `test_protocol.mjs`, `test_replay_eligibility.mjs`.

## Reproduction commands

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo build --locked --offline --release -p slime-cli --bin slime
export SLIME="$CARGO_TARGET_DIR/release/slime"

node --test bench/v010/speed_lab/test_speed_lab.mjs
node bench/v010/speed_lab/verify_lab.mjs --out "$OUT/q03-lab.json"
node bench/v010/speed_lab/run_7family.mjs --slime "$SLIME" --blocks 6 --warmup 1 --out "$OUT/q03-7fam.json"
python3 -B bench/v008/peers/dispatch.py --slime "$SLIME" --out "$OUT/dispatch-peer"
python3 -B bench/v008/peers/dispatch.py --slime "$SLIME" --out "$OUT/dispatch-peer" --verify
python3 -B bench/v008/peers/controls.py --slime "$SLIME" --out "$OUT/dispatch-peer"
node bench/v03/test_evaluator.mjs
node bench/v03/test_generators.mjs
node bench/v03/test_protocol.mjs
node bench/v03/test_replay_eligibility.mjs
```

Raw JSON outputs kept outside Git:
- `q03-lab.json` SHA-256: `334b27cb63ce3c95a7581c72a63e647349615610c8e666ae66909f2048572d41`
- `q03-7fam.json` SHA-256: `391e302363ca16bed9925d81992f0eba871123bd7f25462c716b84949c394d76`

## 7-family Slime vs Rust results (Apple M5 Max, busy host `loadavg [12.82, 24.17, 31.78]`)

All 7 workloads produced **identical exact checksums** across Slime and Rust on every alternating `AB/BA` invocation. Ratios are `Slime / Rust` steady-state (`< 1.0` = Slime faster, `> 1.0` = Slime slower).

| Family | Layout class | N | Exact checksum | Ratio median (99.96% CI) | Verdict | Steady ms (S / R) | Cold wall ms (S / R) | Setup ms (S / R) | Compile ms (S / R) | Binary B (S / R) | Peak RSS KiB (S / R) | Growth slope α (S / R) |
| --- | --- | ---: | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `f1_sum_plain_array` | `plain_array` | 80000 | `4129195989040034848` | `0.941x` (`[0.820, 1.037]`) | inconclusive | 0.319 / 0.337 | 38.19 / 47.47 | 0.145 / 0.152 | 366 / 137 | 33888 / 492232 | 2336 / 2528 | 1.024 / 1.016 |
| `f2_stable_filter_handles` | `value_records` | 32000 | `-311315006609562400` | **`1.102x`** (`[1.016, 1.210]`) | regression | 0.962 / 0.868 | 29.83 / 50.06 | 0.091 / 0.075 | 363 / 149 | 33896 / 492288 | 2832 / 2656 | 1.206 / 1.088 |
| `f3_particles_soa` | `plain_array` | 64000 | `6701005223448790002` | **`0.290x`** (`[0.251, 0.376]`) | improved | 0.309 / 1.070 | 35.02 / 51.04 | 0.420 / 0.431 | 354 / 158 | 33888 / 492216 | 2720 / 2896 | 1.106 / 1.045 |
| `f4_order_policy` | `records` | 32000 | `-2859376202187278048` | `0.925x` (`[0.713, 1.352]`) | inconclusive | 2.219 / 2.425 | 28.88 / 67.30 | 0.096 / 0.100 | 400 / 155 | 33888 / 492600 | 2704 / 2896 | 1.041 / 1.085 |
| `f5_dijkstra_pq` | `handles_and_heap` | 8000 | `1586805442243006495` | **`1.074x`** (`[0.965, 1.176]`) | inconclusive | 1.206 / 1.108 | 37.98 / 44.14 | 0.078 / 0.070 | 435 / 227 | 33904 / 492192 | 2080 / 2224 | 1.029 / 0.942 |
| `f6_text_scan` | `plain_array` | 128000 | `10191442479312367104` | `0.993x` (`[0.927, 1.063]`) | inconclusive | 1.518 / 1.525 | 25.34 / 47.09 | 0.196 / 0.197 | 351 / 126 | 33888 / 491760 | 1808 / 2000 | 0.921 / 1.047 |
| `f7_biquad_dsp` | `plain_array` | 128000 | `-7876869203130145280` | **`2.698x`** (`[2.645, 2.772]`) | regression | 10.303 / 3.788 | 42.63 / 45.62 | 0.233 / 0.238 | 354 / 139 | 33888 / 492176 | 2688 / 2880 | 1.000 / 1.014 |

**Losing families (steady median > 1.0, printed honestly):**
- `f2_stable_filter_handles` (`1.102x`, `value_records`)
- `f5_dijkstra_pq` (`1.074x`, `handles_and_heap`)
- `f7_biquad_dsp` (`2.698x`, `plain_array` — real codegen gap worth filing for follow-up optimization)
- **Compile time:** Slime is `1.9x–2.8x` slower to compile than `rustc` (`351–435 ms` vs `126–227 ms`).
- **Binary size & RSS:** Slime binaries are `33.9 KB` vs Rust `492 KB` (`~14.5x` smaller), with slightly lower RSS on 6/7 families (`f2` is `2832` vs `2656 KiB`).

## Raised-bar speed-lab verification (`verify_lab.mjs`)

- **Calibration (`sigma = 0.4%`, 30 `AB/BA` pairs, `REGRESSION_Z = 3.54`):**
  - Planted `2%` slowdown caught: **`20 / 20`**
  - False alarms on unchanged null: **`0 / 100`**
- **Compiled native quadratic growth attack (`N = 512, 1024, 2048, 4096`):**
  - Quadratic caught: **`20 / 20`** (sample fit: `slope = 2.0006`, `r2 = 1.0`, `36 us -> 147 us -> 580 us -> 2318 us`)
  - Linear false alarms: **`0 / 20`**
- **Honest live busy-host wall-clock probe (`loadavg [37.45, 35.76, 37.64]`, 12 pairs):**
  - `A vs A`: `median = 0.991458`, 99.96% CI `[0.939558, 1.049625]`, verdict = **`inconclusive`**
  - `A vs A+2%`: `median = 1.001138`, 99.96% CI `[0.956494, 1.040277]`, verdict = **`inconclusive`**
  - Demonstrates fail-closed noise handling instead of claiming false precision on a contended host.
- **Energy meter:** `available: false`, `joules: null` (`unprivileged macOS user space exposes no calibrated per-process joule meter`).

## Existing peer checks

- `test_speed_lab.mjs`: **4/4 passed** (`71 ms`).
- `bench/v008/peers/dispatch.py`: `Matched 109 queries in each of four runs. No comparative speed verdict.`
- `bench/v008/peers/dispatch.py --verify`: `Dispatch peer results checked`.
- `bench/v008/peers/controls.py`: `Relocated evidence passed. Rejected 9 missing or changed metadata fields and 2 changed link inputs.`
- `bench/v03/test_evaluator.mjs`, `test_generators.mjs`, `test_protocol.mjs`, `test_replay_eligibility.mjs`: all passed.
- `swarm.py verify --against origin/v0.1.0/integration`: passed (`177 work orders, 45 gates, 28 inherited tickets`).

## Still open (honest status)

- **External hardware requirement (`OWNER-LIST.md`):**
  - `hardware: one Mac and one Linux machine kept quiet for measurements`
- **Raised-bar live quiet-host run:** the `20/20` planted 2% slowdown check uses calibrated `sigma = 0.4%` noise; on this contended swarm host (`loadavg 37`), live wall-clock `A vs A+2%` honestly reports `inconclusive`. A quiet Mac + Linux rerun of `verify_lab.mjs` and `run_7family.mjs` (30+ blocks) is required to close the quiet-host target.
- **Peer & operation gaps:**
  - Blood v0.0.22 binary not cached offline on this host (`unavailable_offline_not_in_lockfiles`).
  - `f3_particles_soa.slime` initially failed with `E0310` (`f32.to_i32()` missing; worked around identically via `.to_f64().to_i64()` in both Slime and Rust).
  - `bench/v03/test_field_parity.mjs` and `test_w4_parse.mjs` require `target/debug/slime` (not built for this release-only run).
  - `f7_biquad_dsp` (`2.698x` slower than Rust) and `f2_stable_filter_handles` (`1.102x`) remain open performance defects for follow-up optimizer work.
  - Zero changes to compiler, runtime, `Cargo.toml`, `Cargo.lock`, or existing `bench/v03/` / `bench/v008/` files.

## Round 2 review fixes (`#337` by `helium-spruce`)

1. **`bench/v010/speed_lab/lab.mjs`:** read `boot.ci95_low` / `boot.ci95_high` from `bootstrapPairedRatioCI` (fixing dropped `boot_95_low` / `boot_95_high` JSON fields).
2. **`bench/v010/speed_lab/lab.mjs`:** `parseWorkloadOutput` now requires **exactly 1** comma-bearing CSV result line (rejects ambiguous multi-line CSV while still accepting Slime's trailing integer exit-status line).
3. **`bench/v010/speed_lab/lab.mjs`:** replaced fixed normal `z = 3.54` at small sample sizes with Student-$t$ critical values (`studentTCrit9996(df)`, exact lookup table for one-sided $\alpha = 0.0002$ / two-sided 99.96%, conservative lower-`df` knot between entries, `REGRESSION_Z = 3.5401` for `df > 120`; `crit_t = 8.3634` at `n = 6`).
4. **`bench/v010/speed_lab/run_7family.mjs`:** verified bit-exact Slime vs Rust checksum parity at every growth-curve size `n` (and equality with `paired.checksum` at `primaryN`). Also clarified `f2_stable_filter_handles`'s `layout_class` from `handles_and_records` to `value_records` (matches its value-copied `@copy struct Rec` in `Vec<Rec>` implementation).
5. **`bench/v010/speed_lab/test_speed_lab.mjs`:** added regression checks for multi-line CSV rejection, populated `boot_95_low`/`boot_95_high`, and `0/200` small-sample false alarms at `n = 6`.

Round 2 verification results:
- `node --test bench/v010/speed_lab/test_speed_lab.mjs`: **4/4 pass** (`85.7 ms`).
- `node bench/v010/speed_lab/verify_lab.mjs` (`loadavg [23.78, 32.3, 43.04]`): `calibration_sigma_0_4pct_30pairs` `20/20` caught / `0/100` null false alarms; `compiled_growth_attack` `20/20` quadratic caught (`slope = 1.9809, r2 = 1.0`) / `0/20` linear false alarms; live host probes (`crit_t = 5.2022`, `n = 12`): `same` `0.992978` (`boot95 [0.9778, 0.9987]`, `inconclusive`), `slow` `1.01884` (`boot95 [1.0069, 1.0275]`, `inconclusive`).
- `run_7family.mjs --blocks 6 --warmup 1` (release `slime` `sha256: 41c08d9e6fca74aa3471432dc1a9f1aebda9223165b201998f4a68d127d23170`, `7fam sha256: 8a5b3364188e2e0daf77d7f19570df22b5853f86b771f088e105b6233738098b`, `crit_t = 8.3634`, all 7 growth-curve checksums matched at every size): `f1` `0.964x` (`inconclusive`), `f2` `1.047x` (`inconclusive`), `f3` `0.286x` (`improved`), `f4` `1.152x` (`inconclusive`), `f5` `1.067x` (`inconclusive`), `f6` `1.046x` (`inconclusive`), `f7` `2.703x` (`regression`); `losing_families_steady`: `f2`, `f4`, `f5`, `f6`, `f7` (honestly reported under busy swarm load).
- `dispatch.py` + `--verify` + `controls.py`: PASS (`109` queries matched, `9` metadata + `2` link tampers rejected).

## Round 3 review fix (`#459` by `helium-spruce`)

1. **`bench/v010/speed_lab/lab.mjs` (`evaluatePairedRatios`):** default verdict changed from `"unchanged"` to `"inconclusive"`; `"unchanged"` is now emitted only when the CI lies within `[1 - maxHalfWidth, 1 + maxHalfWidth]` and contains `1.0` (`ciLow <= 1.0 && ciHigh >= 1.0`). Prevents shifted or asymmetric CIs with `halfWidth <= maxHalfWidth` from being reported `"unchanged"`.
2. **`bench/v010/speed_lab/test_speed_lab.mjs`:** added regression checks for `1.009/1.031`, `1.008/1.032`, `0.968/0.992`, `1.001/1.004`, and `0.995/1.022` all returning `"inconclusive"`.
3. **Doc sync:** updated `studentTCrit9996(df)` / `REGRESSION_Z = 3.5401` and `f2_stable_filter_handles` `value_records` labels above.

Round 3 verification results:
- `node --test bench/v010/speed_lab/test_speed_lab.mjs`: **4/4 pass** (`75.0 ms`).
- `node bench/v010/speed_lab/verify_lab.mjs` (`loadavg [6.1, 17.07, 32.89]`): `calibration_sigma_0_4pct_30pairs` `20/20` caught / `0/100` null false alarms; `compiled_growth_attack` `20/20` quadratic caught (`slope = 1.9791, r2 = 1.0`) / `0/20` linear false alarms; live host probes (`crit_t = 5.2022`, `n = 12`): `same` `0.999309` (`ci9996 [0.919104, 1.091497]`, `boot95 [0.9672, 1.0299]`, `inconclusive`), `slow` `1.017984` (`ci9996 [0.983912, 1.041421]`, `boot95 [1.0009, 1.0216]`, `inconclusive`).

## Wave 1A Addendum — Float-to-Integer Method Parity (`to_i32`, `to_i64`, `to_u64`)

- Added `to_i32`, `to_i64`, and `to_u64` to float receivers in `crates/slime-check/src/calls/methods.rs` (matching GPU `slime-lower/src/gpu/entry.rs` `to_i32` / `trunc_i32` support).
- Wired `to_i32` (matching `trunc_i32`) and full-range checked `to_u64` (splitting at `2^63` and trapping on negative, `NaN`, `Inf`, and `>= 2^64` without modifying `slime-mir/`) for `f32`/`f64` in `crates/slime-lower/src/calls/method.rs`.
- Verified with `crates/slime-lower/tests/q03_float_int_cast_parity.rs` across VM, Cranelift JIT, and GPU shader lowering.
