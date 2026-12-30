# E04 evidence — Can every edit be answered in ten milliseconds?

**Status:** experiment submitted for independent review
**Work branch:** `v0.1.0/work/E04-can-every-edit-be-answered-in-ten-millis`
**Base:** `v0.1.0/next` at `be386d0b9dade3ce6c16d885163c08ee14a66008`
**Commit:** `93bd5b9652ce74f0331d9df1158a6daa68f38d59` (experiment code and raw logs; this evidence file is added in the submission commit on top)
**Reserve:** `experiment-e04`

## Question, experiment and decision

Question: `slime check --watch` rechecks everything after a one-line edit:
about 1,100 ms for 95,000 lines, and its report says `incremental: false`.
First experiment: cache results for each function in the 95,000-line program
and time one body edit. Fallback: answer types first and borrows a moment
later, while V05 keeps the 10 ms target open.

**Decision: no for "every edit in ten milliseconds" with the per-function
cache reachable through today's public checker API on the registered host;
the 10 ms target stays open in V05.** The first experiment shows the path is
real but conditional:

- A same-length body edit falls from baseline p50 **2,478 ms** (100/100
  events `incremental: false`) to p50 **8.0 ms internal / 11.1 ms external**
  with today's public incremental checker API, and to p50 **3.9 ms internal
  / 6.1 ms external** (min 4.4 ms) when the experiment's cached-capability-
  facts simulation removes the module-wide body scan. The external p95 is
  still 13.8 ms cached / 32.1 ms default under the shared host load (100
  samples; no p99 claim).
- A one-line **length-changing** body edit (7 -> 128 bytes) still takes p50
  **17.2 / 23.0 ms** today and **10.1 / 13.1 ms** (internal / external) with
  cached facts because parser and HIR relocation walk every suffix item.
- A **signature** edit with its caller updated takes p50 **25.0 / 27.6 ms**
  today and **18.8 / 23.4 ms** with cached facts because
  `check_module_same_bindings_owned` copies the 161,504-entry type table
  when node IDs shift.
- The differential trial checked **10,000/10,000** edits against independent
  clean checks with **zero mismatches** (500 expected recovery fallbacks for
  the 500 diagnostic-repair steps). Clean check p50 was 855 ms wall under
  the shared host load; internal incremental p50 was 10.6 ms same-length
  body, 35.0 ms length-changing body, 69.4 ms `quote` signature, 33.5 ms
  unused-rule signature (hotloop CPU/edit for the clean path is in the
  tables above).

The fallback (types first, borrows later) does not address these costs:
borrow checking is interleaved in the same checker and the measured costs
are module-wide preprocessing, suffix relocation and type-table copying,
not borrow checking. V05 should keep the 10 ms target and fix those three
costs plus wire a resident cache into `slime check --watch`.

## Exact build and artifacts

- Host: Apple M1 Pro (10 cores, 32 GiB), macOS 27.3 (Darwin arm64).
  Shared builder host under concurrent swarm compile/test load. Every raw
  JSONL row records `load1`; ranges are repeated in each table.
- Tool versions: Rust 1.99.1, Cargo 1.99.1, LLVM/Clang/LLD 23.1.8, Node
  25.6.1, Python 3.14.6.
- `slime` built from base `be386d0b` with
  `cargo build --locked --release -p slime-cli` (slime-cli sources untouched
  by E04; only `experiments/v010/e04/` and this evidence file are added):
  SHA-256 `54c5e1071f2639261751e6bb84effd76b4cb9ec9f5e24055d5b7a8c8137923de`.
- `slime-e04-edit-cache` built with
  `cargo build --release --manifest-path experiments/v010/e04/Cargo.toml`:
  SHA-256 `91d9959aa25dd44e42ed217606ed7292ace38406d626ea2c1ca132d219bfccbd`.
- Experiment crate: `experiments/v010/e04/` (fixture, `EditCache`
  prototype, CLI `generate`/`check`/`watch`/`hotloop`/`trial`, external
  `bench.mjs`, README, unit tests, raw results). Standalone workspace; no
  compiler crate was modified.
- Results: `experiments/v010/e04/results/` (small raw JSONL/JSON and hotloop
  logs; hashes at the bottom of this file).

## Registered conditions

- Fixture: deterministic 95,000-line single source file (`src/fixture.rs`):
  9,499 ten-line rule functions plus ten wrapper lines. Every function body
  makes a call, so `slime check --watch`'s closed-leaf path declines an edit
  and falls back to a full check, matching the reported starting point. The
  baseline runner checks every event reports `incremental: false`; the
  prototype checks `incremental: true` and `fallback: null`.
- `body`: `price()` body `base(7)` <-> `base(8)` (same byte length).
- `body_len`: `price()` body `base(7)` <-> `base(128)` (byte length changes).
- `signature`: `quote` one parameter <-> two parameters (`fee: i32`) with
  `quote`'s body and caller `entry` updated in the same save.
- External boundary (`bench.mjs`): starts `performance.now()` immediately
  before atomically writing the 95,000-line file and stops when the
  watcher's JSON check event arrives on stdout. The file is re-read before
  the watcher reports. A 10 ms gap precedes each edit. 100 alternating
  edits per stratum for baseline, default prototype and cached-facts
  prototype; `writeMs` (write + rename), per-stage internal microseconds,
  `load1`, and initial cold-start time are recorded per row. All runs kept
  the same fixture hash and binary hashes.
- Prototype (`src/cache.rs`): resident parse tree, HIR, `CheckResult`,
  `CheckSigCache` and a cold direct-call graph. Body edit uses
  `slime_syntax::reparse_module_range`, `slime_hir::relower_module`, and
  `slime_check::check_module_same_bindings_owned` so only the changed
  definition is lowered and checked and every other definition's result is
  retained. Signature edits also recheck transitive callers; unsupported
  shapes fall back to a clean check. This is an experiment prototype, not
  the V05 feature (single file, cold call graph, recovery falls back).
- `--simulate-cached-facts` option: hides unchanged function bodies while
  `Checker::new` performs the module-wide capability scan and restores them
  before the next edit. It is valid only when all cached capability facts
  are empty (this fixture's case), and its separate 200-edit differential
  run still compares every result with a clean check. It estimates what
  caching module-level facts could achieve and is not shippable code.
- CPU-time attribution: `hotloop` ran 200 edits for each kind with
  `/usr/bin/time -l`; a separate 0-edit run measured the same process's
  cold load and process overhead (user 0.23 s, sys 0.04 s, peak RSS
  266,043,392 B). Per-edit CPU below is `(user - 0.23) / 200`; it is an
  upper bound including process/harness work, not a thread-CPU-timer claim.

## Exact commands run

From the repository root with the swarm environment loaded (see
`experiments/v010/e04/README.md`; no absolute paths are stored here):

```sh
cargo build --locked --release -p slime-cli
cargo build --release --manifest-path experiments/v010/e04/Cargo.toml --offline
cargo clippy --release --manifest-path experiments/v010/e04/Cargo.toml --offline -- -D warnings
cargo test --release --manifest-path experiments/v010/e04/Cargo.toml --offline

node experiments/v010/e04/bench.mjs --slime "$CARGO_TARGET_DIR/release/slime" \
  --prototype "$CARGO_TARGET_DIR/release/slime-e04-edit-cache" \
  --mode baseline --strata body,signature --rounds 100 \
  --out experiments/v010/e04/results/tmp/baseline-100
node experiments/v010/e04/bench.mjs --slime "$CARGO_TARGET_DIR/release/slime" \
  --prototype "$CARGO_TARGET_DIR/release/slime-e04-edit-cache" \
  --mode prototype --strata body,body_len,signature --rounds 100 \
  --out experiments/v010/e04/results/tmp/prototype-seq-100
node experiments/v010/e04/bench.mjs --slime "$CARGO_TARGET_DIR/release/slime" \
  --prototype "$CARGO_TARGET_DIR/release/slime-e04-edit-cache" \
  --mode prototype --strata body,body_len,signature --rounds 100 \
  --simulate-cached-facts --out experiments/v010/e04/results/tmp/prototype-cached-facts-seq-100

BIN="$CARGO_TARGET_DIR/release/slime-e04-edit-cache"
/usr/bin/time -l "$BIN" hotloop --kind body --edits 0
for mode in default cached; do for k in body body_len signature; do
  extra=""; [ "$mode" = cached ] && extra="--simulate-cached-facts"
  /usr/bin/time -l "$BIN" hotloop --kind "$k" --edits 200 $extra
done; done

"$BIN" trial --edits 10000 --jobs 10 \
  --out experiments/v010/e04/results/tmp/trial10000.json
"$BIN" trial --edits 200 --jobs 2 --simulate-cached-facts \
  --out experiments/v010/e04/results/tmp/trial-cached-facts-200.json
```

`cargo fmt --manifest-path experiments/v010/e04/Cargo.toml -- --check`
passes; clippy with `-D warnings` passes; release tests pass 5/5.

## Failing and passing controls

- **Failing control:** `slime check --watch --json` on the fixture. Body
  edits: 100/100 events `incremental: false`, p50 2,478.27 ms (load1
  100.6–154.1). Signature edits: 100/100 `incremental: false`, p50
  2,046.92 ms (load1 122.3–162.8). Expected: `incremental: false` and far
  above 10 ms. Observed: exactly that; cold watcher startup (spawn to first
  event) was 4,492 ms body / 4,234 ms signature under the same load.
- **Passing controls:** `cargo test --release --manifest-path
  experiments/v010/e04/Cargo.toml` passed 5/5: fixture is exactly 95,000
  lines and valid; body edit rechecks one definition and equals clean;
  signature edit rechecks caller and equals clean; diagnostic edit and
  repair equal clean; cached-facts simulation equals clean. The external
  watcher runs verified every event had zero diagnostics and no fallback;
  the differential trials are the 200-edit cached-facts and 10,000-edit
  default controls below.

## Raw results

Times in ms. External = save start to printed message by `bench.mjs`;
internal = prototype `Cache::apply` whole call; p50/p95/max from 100
samples (max shown instead of p99 because 100 samples cannot support a p99
claim per the scorecard). Load average ranges are in every raw row.

### Baseline `slime check --watch --json` (100 edits/stratum)

| Stratum | External p50 | External p95 | Max | Min | `incremental` | Cold startup |
| --- | ---: | ---: | ---: | ---: | --- | ---: |
| body (`base(7)`->`base(8)`) | 2,478.27 | 3,502.19 | 4,238.80 | 469.85 | false x100 | 4,492.00 |
| signature (`quote` + caller) | 2,046.92 | 4,007.57 | 6,266.40 | 1,081.90 | false x100 | 4,233.67 |

Load1 range body 100.6–154.1; signature 122.3–162.8. The minimum 469.85 ms
shows the same cold check on a less contended sample; the host load inflated
absolute times compared with the 1,100 ms prior review, and every event
still rechecked everything.

### Per-function cache prototype, default public API (100 edits/stratum, load1 104.9–114.4)

| Stratum | External p50 / p95 / max | Internal p50 / p95 / max | Reparse p50 | Relower p50 | Check p50 | CPU/edit |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| body (same length) | 11.14 / 32.07 / 54.41 | 8.04 / 29.46 / 41.22 | 0.136 | 0.595 | 7.004 | 8.35 |
| body_len (7->128) | 22.98 / 86.44 / 174.71 | 17.17 / 79.25 / 102.83 | 2.136 | 4.982 | 8.040 | 12.45 |
| signature (caller updated) | 27.60 / 47.17 / 80.84 | 24.95 / 43.99 / 68.55 | 2.679 | 4.809 | 15.827 | 19.4 |

All 300 events `incremental: true`, `fallback: null`, zero diagnostics.
Cold watcher startup was 384 ms (body), 272 ms (body_len), 316 ms
(signature) under the same load.

### Prototype with cached-module-facts simulation (100 edits/stratum, load1 92.7–99.0)

| Stratum | External p50 / p95 / max | Internal p50 / p95 / max | Reparse p50 | Relower p50 | Check p50 | CPU/edit |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| body (same length) | 6.07 / 13.80 / 149.95 | 3.85 / 9.07 / 148.14 | 0.144 | 0.631 | 2.690 | 2.65 |
| body_len (7->128) | 13.05 / 39.04 / 135.79 | 10.12 / 32.32 / 133.92 | 2.095 | 4.584 | 2.539 | 9.10 |
| signature (caller updated) | 23.41 / 65.67 / 94.53 | 18.81 / 62.29 / 85.78 | 1.862 | 4.410 | 10.614 | 15.3 |

All 300 events `incremental: true`, `fallback: null`, zero diagnostics. The
same-length body minimum external time was 4.38 ms; body_len minimum
9.84 ms; signature minimum 14.51 ms. Cold watcher startup was 262 ms,
378 ms, 305 ms respectively.

### Differential trial (10,000 edits)

`trial --edits 10000 --jobs 10` checked **10,000/10,000** steps with
**zero mismatches** across all published `CheckResult` fields against
independent clean parse -> lower -> check on each exact new source. The
deterministic cycle had 2,734 same-length body edits, 2,266 length-changing
body edits, 2,000 `quote` signature edits with caller, 2,000 unused-rule
signature edits, 500 diagnostic errors and 500 diagnostic repairs. The 500
repairs fell back to clean recheck (`fallbacks: {"recovery": 500}`) as
designed; no other fallback occurred. Clean check p50/p95 was
854.6/1,734.9 ms wall under shared host load (clean `us` includes the full
parse -> lower -> check; CPU was about 0.23 s per check from the hotloop
run). Internal incremental p50/p95/p99 (shared-host wall):

| Kind | n | Total p50 / p95 / p99 | Reparse p50 | Relower p50 | Check p50 |
| --- | ---: | ---: | ---: | ---: | ---: |
| body (same length) | 2,734 | 10.60 / 159.86 / 252.00 | 0.164 | 0.611 | 9.468 |
| body_len | 2,266 | 34.95 / 258.33 / 389.84 | 3.226 | 6.434 | 9.692 |
| signature (quote + caller) | 2,000 | 69.35 / 324.09 / 441.07 | 3.681 | 7.683 | 25.740 |
| signature_unused (rule) | 2,000 | 33.55 / 254.27 / 393.53 | 1.832 | 4.084 | 17.071 |
| diagnostic_error | 500 | 33.48 / 266.85 / 373.62 | 1.921 | 4.009 | 17.246 |
| diagnostic_repair | 500 | 927.16 / 2,003.04 / 2,434.50 | 0 | 0 | 0 (full check) |

The trial's internal p50s are higher than the 100-edit bench p50s because
10 workers shared the heavily loaded host; raw JSON (including clean-time
distribution and every category) is in
`experiments/v010/e04/results/trial-10000.json`.

### Cached-facts simulation differential control (200 edits)

`trial --edits 200 --jobs 2 --simulate-cached-facts` checked 200/200
edits with zero mismatches against clean checks; 10 recovery fallbacks were
the expected diagnostic-repair steps. Internal p50: body 3.62 ms,
body_len 10.96 ms, signature 31.55 ms, unused signature 14.49 ms; clean
check p50 896.9 ms under concurrent load. Raw JSON:
`experiments/v010/e04/results/trial-cached-facts-200.json`.

### Cost in time, size and memory

- Clean check memory: `slime-e04-edit-cache check` (parse -> lower ->
  check) peaked at 261,963,776 B RSS; cold prototype load peaked at
  266,043,392 B RSS (`/usr/bin/time -l`) and stayed constant across edits.
  Baseline cold watcher startup on shared load was 4.2–4.5 s; prototype
  cold startup was 0.26–0.38 s.
- Prototype resident cache: 269 MB peak RSS for cold load + edit (same
  order as one clean check); cold load CPU user 0.26 s + sys 0.04 s for the
  full fixture + signature cache + call graph.
- Experiment code and raw logs: about 3,000 lines / 284 KB under
  `experiments/v010/e04/` (source + 22 raw result files), tracked in the
  code commit; the 10,000-edit trial ran with 10 shard workers peaking
  around 7.4 GB RSS on the shared host.

## Bottleneck analysis

1. **Module-wide capability scan on every incremental check.** The public
   `check_module_same_bindings_owned` calls `Checker::new`
   (`crates/slime-check/src/checker.rs:1357`), which calls
   `inferred_caps: t11::infer_private_uses(hir)` at line 1405;
   `infer_private_uses` (`crates/slime-check/src/t11.rs:14`) walks every
   function body in the module. Hiding unchanged bodies cut same-length
   body edit CPU/edit from 8.35 ms to 2.65 ms and check p50 from 7.00 ms to
   2.69 ms. The fixture has empty capability facts; a real V05 cache must
   store and reuse those facts keyed by definition instead of rescanning.
2. **Suffix span relocation on length-changing edits.** `reparse_module_range`
   shifts every suffix AST item when byte length changes
   (`crates/slime-syntax/src/incremental.rs:357`), and `relower_module`
   visits every suffix function/test/local to relocate byte and HIR spans
   (`crates/slime-hir/src/lower.rs:696` onward). That makes even a one-byte
   length change cost about 2.1 ms parser plus 4.4–4.8 ms HIR on a file
   where the edit is near the top (and much more under contention).
   Offset-relative or lazily shifted spans are needed for constant-time
   edits.
3. **Whole type-table copy on signature edits.** When node IDs shift,
   `check_module_same_bindings_owned` leaves the fast path
   (`old_rechecked_ranges` empty or `hir_delta != 0`; checker.rs:660) and
   copies/remaps all 161,504 prior expression-type entries
   (`merge_reusable_ranges`; checker.rs:871). Signature check p50 is
   15.8 ms default / 10.6 ms cached-facts vs 2.7 ms body check. V05 needs a
   delta or structurally shared type table.
4. **The watcher never reaches the cache.** `slime check --watch` cold
   compiles with a fresh `SlimeDb` for every edit when the closed-leaf patch
   declines (`crates/slime-cli/src/test_watch.rs`), so the existing
   per-definition cache in `slime-db` is discarded; the report says
   `incremental: false`. Wiring the resident cache into `Check` is the first
   V05 step.

## Which later orders this changes

- **V05 (answer every edit in ten milliseconds):** must cache module-level
  capability/effect facts (avoid `Checker::new`'s whole-module body scan),
  make suffix span relocation constant-time or lazy, use a delta type
  table for signature edits, and keep a resident check cache in
  `slime check --watch` instead of falling back to cold compile. The 10 ms
  A27 target remains open; the experiment supports keeping it rather than
  dropping it, because the same-length body path already has 2.65 ms
  CPU/edit with cached facts.
- **B04 / Q08 (edit to running):** cannot meet the 50 ms save-to-running
  budget until V05 removes the module scan and suffix relocation; B04's
  40 ms from checked change can use the fast body path once V05 exposes it.
- **A17 / A27 scorecard:** A27 is not met (p99/under-10 ms for every body
  edit); A17's signature ceiling (150 ms with 10–50 callers) is not
  threatened by the measured signature p50 25.0 ms default / 18.8 ms cached,
  but p99 still needs a quiet-host, 1,000+ sample run in V05.

## What is still not true / limits

- The shared builder host was heavily loaded (load1 100–163 across the
  runs); external p95/p99 are dominated by scheduler stalls and are not a
  quiet-machine p99 result. Raw per-row `load1` is kept; CPU-time numbers
  and single samples as low as 4.06 ms (cached-facts body external) and
  469.85 ms (baseline body external) are included rather than hidden.
- Only 100 external samples per stratum; no p99 claim is made. A27's p99
  claim requires a quiet host and at least 1,000 observations; V05 owns it.
- Prototype limits: single file, no package/workspace mode, cold direct-call
  graph not updated for new call edges, no effect-invalidation of callers,
  recovery falls back to a full check, and no MIR/index/diagnostics render
  path. It is an experiment, not finished V05 work.
- Cached-facts simulation is a measured estimate that hides unchanged
  bodies from `Checker::new`; it is only valid when cached capability facts
  are empty and is not shippable. A real implementation needs a public
  checker entry that accepts cached facts.
- The fallback "types first and borrows a moment later" was not implemented
  because the measured bottleneck is not borrow checking; if V05 later
  splits phases, it should re-measure these three costs.
- No external hardware/Linux/Windows checks; all timings are Apple M1 Pro
  arm64. The two paired engines and clean check equivalence are CPU checker
  semantics; no VM/JIT/native/wasm code generation is exercised by this
  experiment (it checks only).

## Raw log hashes (SHA-256)

```text
2aa88b1cdb01db19fd4f06739b0409c930ba53d5865758d0939c7eee92a211b5  results/baseline-100/baseline.jsonl
712c459fc7261c47aafab3feabeb3ec30c93491ad78ccbe0b6f93385019b8b6e  results/baseline-100/summary.json
39e5ea2bfaf200b11c6f9ace191fae21daaf1e9ab41ebea570bcca564ab2ae16  results/hotloop/cached-body.json
30436e661fe9585ae22158cc0e474ba08447497dec3670304ebfbbb281c8c52b  results/hotloop/cached-body.time.txt
e69d0dda8287c58463131b99dc79d890eb6946b29de7039388321d63b5d05ed6  results/hotloop/cached-body_len.json
89c2e7fa90ab7d4e778f195e971db5210d406cfa6f517e57754a5f038e61a17f  results/hotloop/cached-body_len.time.txt
67837587088331e363fb014f83edcc3dae5d89ebef5dd4e515909e53f06cd206  results/hotloop/cached-signature.json
907708f0590fab9957a69bdbf106e9d029703851bb0b576180d18470df14b869  results/hotloop/cached-signature.time.txt
994525e3a3f1115c3e90bba55ee73cea151ffce7934ef9f173e0497de1b5fc74  results/hotloop/cold0.json
1eb0a8f8670a5919bcf2b13d915f51f7146181e2733b792ad88361463c1e2b64  results/hotloop/cold0.time.txt
6f8bf8cca0cfbaaf5c4bbeb9011c7fd1a34135557e1fc83cb407cb29f4ae48e0  results/hotloop/default-body.json
7f92b91de9276b29d63f6764de91866be482001eb5a9e47818dc5ce878880308  results/hotloop/default-body.time.txt
730bd90c595787458a224d9499fce0f333e76b9f2d5c439c4d2be02b532a0d5d  results/hotloop/default-body_len.json
5809f23ded5f79e30e5cc1089cc0f7de6665a050b1940c0a3148045ae961d14e  results/hotloop/default-body_len.time.txt
e66530930576a1dd567c5a46046c7db004bca7f310992a14547f70f888b51ddd  results/hotloop/default-signature.json
340fefd624efac830bd472f9781d3ee4ffcf64903e25e2c9dc8a2eac817a2687  results/hotloop/default-signature.time.txt
bc6e4100945dfc6ae47b694edb6f5ad6e976b7d998486df16ee09b4a991acca4  results/prototype-cached-facts-100/prototype.jsonl
0f06e835c603ffdb09d3cabd04ad9d855c5ec84ec325c8587b0ad6db30f87911  results/prototype-cached-facts-100/summary.json
544a4bf7083b8f1fce579b46c285849234a04542f847e6143246395572522fb3  results/prototype-default-100/prototype.jsonl
601ff322e32f34d5389a4f2cc6ac213e984e8f2a9b90487f2026df2224caf379  results/prototype-default-100/summary.json
d9cca0407273e4131a1b6b7c3bce75623f709d4bb2ec0648c11f0f95f02610af  results/trial-10000.json
42495492574de08b171d9dd57f25527581ad1ea7d112e2461d7452933075360e  results/trial-cached-facts-200.json
```

## Independent review by cypress, December 29

I reviewed `f4dfe077` independently of thistle. I chose an unchanged caller
before reading the original tests. The new test introduces a missing symbol,
repairs it, changes the callee arity without repairing the caller, inserts a
multibyte comment and restores the original. At every step the cached check
agreed with the fresh result, including the error state. The five original
tests passed before the addition and all six passed afterward.

On an Apple M5 Max with macOS 27.3.1, Rust 1.100.1 and Node 24.24.0, I
rebuilt both binaries with locked dependencies. I reran the commands in
[the experiment](../../../../../experiments/v010/e04/README.md) using the
standalone crate's default release target, five workers for the 10,000
edits and separate output directories. I verified all 22 original result
hashes. All 10,000 fresh comparisons agreed, with 500 reported recovery
fallbacks. The separate 200-edit cached-facts control also had zero
mismatches.

| 100 saves per case | Body median, ms | Length change median, ms | Signature median, ms |
| --- | ---: | ---: | ---: |
| CLI, external | 670.73 | Unmeasured | 674.08 |
| Cache, external | 1089.36 | 440.29 | 253.61 |
| Cache, internal | 7.94 | 10.97 | 12.46 |
| Simulated cached facts, external | 298.35 | 186.15 | 176.12 |
| Simulated cached facts, internal | 2.52 | 5.38 | 9.68 |

All 200 CLI events reported full checks. All 600 prototype events reported
incremental checks without fallback. The machine was under concurrent
build load. Writes alone took a median 93.50 ms in the first prototype
stratum. These timings cannot establish a speedup or qualify V05. The
experiment gives a negative answer for this implementation and leaves
the ten millisecond goal open.

SHA-256 values for the independent run follow.

```text
38f015ea3eb296daa3f15adceb01c1d9469055565fe57f937db16dca972dabe0  slime
31d3e4e790881b27e08bd55d5aeca8bf00de9ae1584d8d73364add9648a8dc66  slime-e04-edit-cache
361157518396dbbccdf8a81d2919c336be80c9f521073d34e2c5f16601a9ae22  trial.json
7b1f1f447552eb29b8f2f7a5aa3eb719eb0217833dc86e814771cd57a963a647  baseline/baseline.jsonl
549f2fb9d4af89ed329883447ef8f42914469cc2512153278c3fbf200f88cca6  prototype/prototype.jsonl
dd1bb4e751300b805867e56fd83240d0f74a096014d8f855dace7f5db9b5ae4a  cached/prototype.jsonl
```
