# v0.0.7 Campaign Evidence (Handoff 04 W7, Handoff 05 Selection & CI Shadow)

All runs executed against `target/release/slime` (`slime 0.0.6`, SHA-256 `b4e2c2f7bcf2b6f97dac52a52443b76d381d0645a43db0f827988d4a3138fa42`) on macOS 27.2.0 ARM64 (Apple M5 Max, 18 logical CPUs, 128 GiB RAM) from base commit `a62835343930b761e8952eb3226b168860e554e2`.

## 1. Handoff 04 — W7 Native Builds (`w7/`)

All scripts exited `0`:
- `w7.jsonl` / `w7-report.json` (`bench/v06/w7/run.mjs` + `report.mjs`): single-sequence timings (ms):
  - `slime_importer_with_order_policy` 1k: baseline `2013.1`, break `14.6`, repair `895.5`, private `869.2`, revert `861.0`, scriptedRepair `910.5`
  - `slime_importer_with_order_policy` 10k: baseline `1398.6`, break `82.2`, repair `1852.8`, private `1120.3`, revert `1031.8`, scriptedRepair `1939.7`
  - `slime_importer_with_order_policy` 50k: baseline `1240.3`, break `209.0`, repair `1145.2`, private `1257.7`, revert `1329.4`, scriptedRepair `1354.6`
  - `lens_cli_with_lens_core` 1k: baseline `1221.7`, break `851.7`, repair `1087.8`, private `1039.1`, revert `1097.1`, scriptedRepair `1939.8`
  - `lens_cli_with_lens_core` 10k: baseline `1237.0`, break `959.8`, repair `1122.9`, private `2281.8`, revert `1324.1`, scriptedRepair `2084.7`
  - `lens_cli_with_lens_core` 50k: baseline `1104.0`, break `1078.8`, repair `1129.0`, private `1349.3`, revert `1253.8`, scriptedRepair `2208.9`
- `reuse.jsonl` (`bench/v06/w7/reuse.mjs`): 43 records, exit 0.
- `host-check.json` (`bench/v06/w7/host-check.py`): all 14 checks passed, `late_link_isolated: true` (includes relink after killed driver, corrupt header/archive, same length+timestamp invalidation).
- `link-check.json` (`bench/v06/w7/link-check.py`): all 16 checks passed (`links: 12`, includes torn record, damaged/missing executable, lost execute bit, search-dir shadowing).
- `rust-publication.json` (`bench/v06/selection/rust-publication.py`): `ok: true`, 22 journal prefixes (`initial: 10`, `replacement: 12`), invalid journals `["damaged","extra","redirected"]`, protected destinations `Cargo.toml`/`build.rs`/`src/lib.rs`/`src`/`src symlink`.

## 2. Handoff 05 — Test Selection (`selection/`)

All scripts exited `0`:
- `run-{0,100,200,300}.jsonl.gz` + `summary.json` (`bench/v06/selection/run.mjs` 2500 × 4 seeds + `report.mjs`):
  - `transitions`: `10000` (`distinctInputs`: `8001`, `valid`: `8804`, `compileErrors`: `1200`)
  - `failingRevisions`: `5600` (>= 500 gate), `failedTests`: `6800`
  - `executed`: `15762`, `reused`: `52270`, `incremental`: `400`
  - `outcomeDigest`: `1c44d26b0961ecc647d324248156440fcafb7a40c42f32e0e192077270917438` (see `summary.json` for exact full hash)
  - Zero missed failures, zero stale diagnostics, zero mismatches vs clean runs.
- `interrupted.json` (`bench/v06/selection/interrupted.py`): `{"afterKill": [2, 0], "afterTruncation": 2, "detectedFailures": 1, "afterRepair": 1}`.

## 3. Handoff 05 — CI Planning Shadow (`ci/`)

`shadow.jsonl` (`bench/v06/ci/shadow.mjs`, exit `0`):
- `diffs`: `100` (`merges`: `43`, `mergesDifferentFromBranch`: `36`, `distinctPathSets`: `93`, `multiPath`: `84`, `multiArea`: `47`)
- `allJobs`: `86`, `fullFallback`: `52`
- `missedHistoricalObligations`: `0`
- Planted downstream faults: `20`, `faultsAllJobs`: `0`, `missedFaultObligations`: `0`, `missedFailures`: `0`, `vmDetected`: `20`, `nativeDetected`: `20`
- Logical checks selected: `1511 / 1600` (`89` omitted = **5.56%** on this compiler-heavy historical window; runner-minute savings are unmeasured and remain below the 35% target until provider timings and finer-grained package/shared-input splitting land).
