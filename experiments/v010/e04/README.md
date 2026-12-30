# E04 — Can every edit be answered in ten milliseconds?

Experiment asked by [E04](../../../docs/v0.1.0/work/E04.md) and the
[scorecard](../../../docs/v0.1.0/SCORECARD.md) rows A01 and A27.

## Question and decision rule

`slime check --watch` reports `incremental: false` and rechecks the whole
95,000-line program after a one-line edit (about 1,100 ms in the prior
review). Does caching checked results per function answer a body edit in
under 10 ms, measured from the file save to the printed message by a driver
outside the tool? If the measured result is a clear no, this order completes
with the raw numbers, the bottleneck, and the fallback for V05.

## Registered conditions

- **Host:** Apple M1 Pro (10 cores, 32 GiB), macOS 27.3 (Darwin arm64).
  The shared builder machine was under concurrent swarm compile/test load;
  load average is recorded per sample in `results/` and repeated in the
  evidence. Timing is wall clock; CPU time from `/usr/bin/time` is reported
  separately for attribution.
- **Toolchain:** Rust 1.99.1, Cargo 1.99.1, LLVM/Clang/LLD 23.1.8, Node
  25.6.1, Python 3.14.6, base `be386d0b` plus this experiment directory.
- **Fixture (`src/fixture.rs`):** deterministic 95,000-line single file:
  9,499 ten-line `rule_NNNNN` functions plus ten wrapper lines (`base`,
  `price`, `limit`, `identity`, `quote`, `entry`, two unused declarations
  and two tests). Every function body makes a call, so the baseline
  `slime check --watch` closed-leaf path declines an edit and falls back to
  a full check, matching the reported starting point. Seed is fixed (no
  random input).
- **Edits:**
  - `body`: `price()` body `base(7)` <-> `base(8)` (same byte length).
  - `body_len`: `price()` body `base(7)` <-> `base(128)` (length changes).
  - `signature`: `quote` one-parameter <-> two-parameter `fee: i32` with
    `quote`'s body and its caller `entry` updated in the same save.
- **Measurement boundary (`bench.mjs`):** the driver writes the 95,000-line
  file with an atomic rename and starts `performance.now()` immediately
  before the write; it stops when the watcher prints its JSON event on
  stdout. Startup cold-check time is recorded separately. Each stratum has
  100 alternating edits after a 10 ms gap; the diagnostic length is checked
  for every event. Raw per-edit timings are saved as JSONL.
- **Differential trial (`trial`):** a deterministic 20-step edit cycle over
  10,000 edits (body constant edits, length-changing body edits, `quote`
  signature edits with the caller updated, extra-parameter signature edits
  on unused rules, an introduced type error and its repair). Every edit is
  compared with an independent clean parse -> lower -> check on the exact
  new source. Comparison covers diagnostics, expression types, call type
  arguments, trait ids, inferred capabilities, shader-only set, GPU
  dispatches, embed requests, coercions, `try`/`extern` tables and transfer
  facts. Any difference fails the trial.
- **Prototype (`src/cache.rs`):** resident parse tree, HIR, `CheckResult`,
  `CheckSigCache` and a cold-direct-call graph. A body edit uses
  `slime_syntax::reparse_module_range`, `slime_hir::relower_module`, and
  `slime_check::check_module_same_bindings_owned`, so only the changed
  definition is lowered and checked and every other definition's result is
  retained. Signature edits also recheck transitive callers; unsupported
  shapes fall back to a clean check. The prototype is an experiment, not
  the V05 feature: it is single-file, caches a cold call graph that is not
  updated for new call edges, and falls back on recovery.
- **Cached-facts simulation option:** `--simulate-cached-facts` hides
  unchanged function bodies while `Checker::new` runs the module-wide
  capability scan and restores them afterwards. It is only valid when all
  cached capability facts are empty (the fixture's case), and the
  differential comparison still checks every answer against a clean check.
  It estimates what a real cache of per-module capability facts could
  achieve; it is not proposed as shippable code.
- **Exit rule:** a measurable `no` (documented raw numbers, bottleneck and
  changed later orders) completes the experiment just as a `yes` does.

## Reproduce

From the repository root, with the swarm environment from the builder
playbook already loaded (`PATH` with LLVM, `CARGO_BUILD_JOBS`, `SLIME_ENFORCE_TIMING`,
`CARGO_TARGET_DIR`):

```sh
cargo build --locked --release -p slime-cli
cargo test --release --manifest-path experiments/v010/e04/Cargo.toml --offline
BIN="$CARGO_TARGET_DIR/release/slime-e04-edit-cache"
SLIME="$CARGO_TARGET_DIR/release/slime"
node experiments/v010/e04/bench.mjs --slime "$SLIME" --prototype "$BIN" \
  --mode baseline --strata body,signature --rounds 100 \
  --out experiments/v010/e04/results/tmp/baseline
node experiments/v010/e04/bench.mjs --slime "$SLIME" --prototype "$BIN" \
  --mode prototype --strata body,body_len,signature --rounds 100 \
  --out experiments/v010/e04/results/tmp/prototype
node experiments/v010/e04/bench.mjs --slime "$SLIME" --prototype "$BIN" \
  --mode prototype --strata body,body_len,signature --rounds 100 \
  --simulate-cached-facts --out experiments/v010/e04/results/tmp/prototype-cached-facts
"$BIN" trial --edits 10000 --jobs 8 \
  --out experiments/v010/e04/results/trial-10000.json
```

## Controls and results

See [the E04 evidence](../../../docs/v0.1.0/evidence/orders/E04/README.md)
for the exact commit, commands, raw numbers, failing and passing controls,
decision and remaining limits. Small unit controls live in `src/cache.rs`
and `src/fixture.rs` and run with `cargo test`.
