# G08 placement checkpoint

**Paused for handoff.** The branch is `v0.1.0/work/G08-choose-the-cheapest-correct-execution-pl`. Resume from this branch after claiming the order. [Brief](../../../work/G08.md) · [Scorecard](../../../SCORECARD.md)

The first control at `aa0c01ab` failed with E0432 for the missing placement APIs on integration `6788a5b2`. Checkpoint `455c3777` adds per-device G07 plan preparation, burst cost estimates, versioned calibration, live-state inputs, hysteresis, offline and forced selection, replay tokens and one-call dispatch. The single focused test uses an empty graph and supplied component estimates. It chose scalar for 1, 8 and 38 calls, chose GPU for 1,000 calls with retained inputs, switched back to scalar for changing inputs and dispatched exactly once on simulated failure. No hardware or release qualification is claimed.

```sh
cargo test --locked --offline -p slime-vm --test g08_placement
cargo clippy --locked --offline -p slime-vm --lib --test g08_placement --no-deps -- -D warnings
cargo clippy --locked --offline -p slime-mir --lib --no-deps -- -D warnings
```

The first two commands passed on macOS ARM64. The final command encounters the existing collapsible match at `autodiff/reverse/analysis.rs:228`. Development already carries `e1b54115` for that issue.

## Remaining work

- Exercise real checked graphs and numeric, shape, byte-stride and capacity rejections. Verify forced failure, stale profile rejection, history drift, hysteresis and reproducibility.
- Connect supplied costs and live states to real scalar, SIMD, multicore and GPU implementations. Measure packing, transfers, load, queue waits, synchronization, cold preparation, actual retained GPU input versions and energy when available.
- Run the 30-kernel by 10-size held-out matrix for fast, slow and absent GPU profiles. Report cold and warm 1, 8, 38 and 1,000-call results with all setup and calibration included, confidence bounds, exact parity and every miss against A11 and the stricter applicable targets.
- Obtain independent review before submission. This order remains open.
