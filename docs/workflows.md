# Working with Slime

Start with the [source build](../README.md#try-slime-from-source). Run these examples from the repository root. Replace `slime` with `target/release/slime` if needed.

## Test a checkout with a deterministic clock

A reservation must be committed or rolled back on every path. The compiler reports `E_LINEAR_UNCONSUMED` if the program drops the reservation. The second purchase below fails on a scheduled tick, so the rollback must restore its stock.

```slime
use std.sim.{SimClock, FaultSchedule16, FaultKind, ReplayDigest}

@linear
struct Reservation { qty: u32, cents: u64 }

impl Reservation {
    fn commit(take self) -> u64 { let Reservation { qty: _, cents } = self; cents }
    fn rollback(take self) -> u32 { let Reservation { qty, cents: _ } = self; qty }
}

@copy
struct Shop { stock: u32, ledger: u64 }

test "linear checkout and deterministic sim replay" {
    let mut shop = Shop { stock: 5u32, ledger: 0u64 }
    let mut clk = SimClock.new(1000u64)
    let mut faults = FaultSchedule16.new()
    let mut digest = ReplayDigest.new()
    assert faults.try_add(2u64, 1u32, FaultKind.CrashStop)
    for _ in 0..2 {
        let _ = clk.advance()
        let res = Reservation { qty: 2u32, cents: 2000u64 }
        shop.stock -= 2u32
        match faults.fault_at(clk.tick, 1u32) {
            .CrashStop => { shop.stock += res.rollback() },
            _ => { shop.ledger += res.commit() },
        }
        digest.record_u64(shop.stock, shop.ledger)
    }
    assert shop.stock == 3u32 && shop.ledger == 2000u64
}
```

## Rewind and `slime prove`

When a scalar operation fails, replay distinguishes releases that happened before the failure from cleanup caused by the failure. A repair can keep an owner alive past that point. Earlier releases must still match, and a saved regression checks the repaired run’s full collection history. See the [move_label regression](v0.0.7-handoff.md#01-replay-regression).

In the development CLI, a recorded failure can be checked against a typed expected result. For example, if an oversized debit should leave two items in stock, the expected answer is `u32:2`. A candidate returning 999 must fail. A candidate returning normally without a supplied expectation can establish only that the trap disappeared.

Run `bash apps/slime_shop/verify_prove.sh` with the local release binary for the scalar example. The check is specific to the recorded inputs. Add a separate test for a successful debit. Replay coverage depends on the backend and captured inputs. Treat recordings as sensitive application data.

## Catch a double charge

Run `python3 -B bench/v06/diff/run.py target/release/slime` to try the [Shop and Studio walkthrough](behavior-diff.md). It stages both versions in a fresh directory. Slime finds the first extra charge in a history of 196 requests, reduces the case to three purchases and verifies a regression test against both versions. The test also catches a checkout that returns the right success response without updating inventory or the ledger.

For a package you are editing, try `slime test PATH --plan --json`. It runs every test and reports the dependencies it found. Use `slime test PATH --watch --reuse --json` to opt into reusing eligible passes. Compare with `slime test PATH --fresh --all` before relying on the result. See the [test planner measurements](v0.6-report.md#test-planning-preview).

For a compiler error, run `slime context path/to/file.slime:42 --json` or call `slime_context` over MCP. Follow `diagnostic_sites` from the failing expression to the operation that imposed the requirement. For example, Slime can point from an aliased callback to a channel send inside the helper. [See the tested cases and limits](v0.6-report.md#higher-order-aliases-capability-inference-and-agent-diagnostics).

## Check a batch of edits

`slime check packages/rate_limiter --watch --json` reports changes automatically. If your tool updates several files together, use `slime check packages/rate_limiter --watch --json --stdin` to control when the checker reads them.

Read the initial JSON line, finish writing and closing all files in the batch, then send `check` followed by LF or CRLF. Read one JSON line before starting the next batch. Each request checks the current files and advances `generation`, even for unchanged inputs. A `check` event reports success. An `error` event lets you repair the files and request another check.

In this mode, file changes alone trigger no output. Closing stdin between requests exits cleanly, even after a diagnostic. Inspect each event for the check result. A malformed or unterminated command exits with a nonzero status. The `--stdin` flag requires both `--watch` and `--json`.

## Rebuild a native library

Run `slime build packages/lens_core --lib --target native --locked --offline --reuse --json` twice with the same compiler and local toolchain. Slime always checks the program, verifies reused outputs and applies current size limits. On a `native_reuse` hit, inspect `native_reuse_basis`. A `mir` hit skips LLVM emission and native tools. An `llvm` hit means the checked program changed but generated identical LLVM. Slime skips object compilation and archiving in that case. Omit `--reuse` for a full build. See [what reuse checks](../bench/v06/selection/README.md#native-library-reuse) and [unchanged build timings](../bench/v06/w7/README.md#unchanged-native-libraries).

Slime also builds a safe Rust crate with `slime build examples/cartridge_demo --target rust --lib --release --reuse --offline --json -o target/demo-rust`. Use its output directory as a Cargo path dependency. A body-only change can require relinking even when the interface stays the same. The [Rust reuse guide](../bench/v06/selection/README.md#rebuilding-a-generated-rust-crate) covers the generated files and how to consume them during a rebuild.

## Rebuild a web module

Run `slime build apps/relay/relay.slime --lib --target web --release --reuse --json -o target/relay-web` twice. A `wasm_reuse` hit skips compiling and linking the module. Slime still checks the source, regenerates bindings and enforces size limits. The same switch works for `--target web-worklet`. See [timings, recovery checks and toolchain requirements](../bench/v06/selection/README.md#wasm-backend-reuse).
