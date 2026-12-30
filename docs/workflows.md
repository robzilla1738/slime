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

A recorded failure can be checked against a typed expected result, with `slime prove RUN --original OLD --source NEW --expect T:V`. Keep the old source, because `prove` needs the exact version that crashed. For example, if an oversized debit should leave two items in stock, the expected answer is `u32:2`. A candidate returning 999 must fail. A candidate returning normally without a supplied expectation can establish only that the trap disappeared.

Run `bash apps/slime_shop/verify_prove.sh` with the local release binary for the scalar example. The check is specific to the recorded inputs. Add a separate test for a successful debit. Replay coverage depends on the backend and captured inputs. Treat recordings as sensitive application data.

## Catch a double charge

Run `python3 -B bench/v06/diff/run.py target/release/slime` to try the [Shop and Studio walkthrough](behavior-diff.md). It stages both versions in a fresh directory. Slime finds the first extra charge in a history of 196 requests, reduces the case to three purchases and verifies a regression test against both versions. The test also catches a checkout that returns the right success response without updating inventory or the ledger.

For a package you are editing, try `slime test PATH --plan --json`. It runs every test and reports the dependencies it found. Use `slime test PATH --watch --reuse --json` to opt into reusing eligible passes. Compare with `slime test PATH --fresh --all` before relying on the result. See the [test planner measurements](v0.6-report.md#test-planning-preview).

When a workspace selects different dependencies for web and native, set
`initializationOptions.slimeCompileTarget` to `"web"` or `"native"` when
starting the language server. The default is native. Restart the session
to switch graphs. Match that choice with `slime context --target` or
the MCP tool's `compile_target`. Save changes before comparing tools.
The language server also sees open buffers. The CLI reads the files on disk.

For a compiler error, run `slime context path/to/file.slime:42 --json` or call `slime_context` over MCP. Follow `diagnostic_sites` from the failing expression to the operation that imposed the requirement. For example, Slime can point from an aliased callback to a channel send inside the helper. [See the tested cases and limits](v0.6-report.md#higher-order-aliases-capability-inference-and-agent-diagnostics).

## Look up a declaration for the target you build

From the checkout, ask for Dispatch's scoring function and run its package tests.

```sh
slime context dispatch_score.score --target native --path packages/dispatch_score --json
slime test packages/dispatch_score --all --fresh --no-record
```

Use `--target web` when the web graph chooses different dependencies. Over
MCP, pass `target` for the symbol and `compile_target` for `native` or
`web`. Omitting the compilation target keeps the original schema.
An explicit target selects schema 2. For ambiguous names, use a package
qualifier or a source path and line number from the diagnostic.

The `api` record includes the exact function header, attributes, UTF-8 byte
range (end exclusive), source SHA-256 and local loaded graph digest. It also
includes the checker’s parameter modes, explicit return sources, required
capabilities and `@no_alloc` flag when available. A false flag does not
establish that the function allocates. Paths enter the graph digest, so it
can change when a checkout moves. Reload after edits or a target change.

`api.docs` comes from source doc comments. `api.example` contains a
same-file test that references the declaration. For `score`, look for the
tie between points 7 and 11 and check both argument orders of `best`.
The lookup itself never executes a test. Missing documentation and examples
are null. With a very small token budget the entire `api` record can be
null and `truncated` will be true. Raise `--tokens` to see the full record.

### Trace a capability through private helpers

In the 0.0.8 checkout, private helpers infer their effects. A public
function must declare the capabilities it exposes. Remove the `uses`
clause from this example to see E0315 and the path
`sample -> nested -> now`. The suggested edit restores the declaration.

```slime
fn now() -> u64 { Clock.now_ns() }
fn nested() -> u64 { now() }
pub fn sample() -> u64 uses { Clock } { nested() }
```

Use a fixed frame delta in simulation tests.

```slime
fn delta() -> f32 { Clock.delta_secs() }
test "frame" {
    with { Clock.Fixed(dt: 0.25f32) } { assert delta() == 0.25f32 }
}
```

`Clock.Fixed` supplies only the frame delta. Calling `Clock.now_ns()`
inside this block produces E0323. Slime already requires `let mut` to
reassign a local binding. A mutable binding alone grants no OS access.

The [capability specification](spec/04-capabilities-and-worlds.md)
lists the operations the checker recognizes, such as `Net.tcp_connect`
and `Fs.open`. Runtime grants still apply.

## Check a batch of edits

`slime check packages/rate_limiter --watch --json` reports changes automatically. If your tool updates several files together, use `slime check packages/rate_limiter --watch --json --stdin` to control when the checker reads them.

Read the initial JSON line, finish writing and closing all files in the batch, then send `check` followed by LF or CRLF. Read one JSON line before starting the next batch. Each request checks the current files and advances `generation`, even for unchanged inputs. A `check` event reports success. An `error` event lets you repair the files and request another check.

In this mode, file changes alone trigger no output. Closing stdin between requests exits cleanly, even after a diagnostic. Inspect each event for the check result. A malformed or unterminated command exits with a nonzero status. The `--stdin` flag requires both `--watch` and `--json`.

## Rebuild a native library

Run `slime build packages/lens_core --lib --target native --locked --offline --reuse --json` twice with the same compiler and local toolchain. Slime always checks the program, verifies reused outputs and applies current size limits. On a `native_reuse` hit, inspect `native_reuse_basis`. A `mir` hit skips LLVM emission and native tools. An `llvm` hit means the checked program changed but generated identical LLVM. Slime skips object compilation and archiving in that case. Omit `--reuse` for a full build. See [what reuse checks](../bench/v06/selection/README.md#native-library-reuse) and [unchanged build timings](../bench/v06/w7/README.md#unchanged-native-libraries).

Slime also builds a safe Rust crate with `slime build examples/cartridge_demo --target rust --lib --release --reuse --offline --json -o target/demo-rust`. Use its output directory as a Cargo path dependency. A body-only change can require relinking even when the interface stays the same. The [Rust reuse guide](../bench/v06/selection/README.md#rebuilding-a-generated-rust-crate) covers the generated files and how to consume them during a rebuild.

## Rebuild a web module

Run `slime build apps/relay/relay.slime --lib --target web --release --reuse --json -o target/relay-web` twice. A `wasm_reuse` hit skips compiling and linking the module. Slime still checks the source, regenerates bindings and enforces size limits. The same switch works for `--target web-worklet`. See [timings, recovery checks and toolchain requirements](../bench/v06/selection/README.md#wasm-backend-reuse).
