# Slime

> [!WARNING]
> **Very early preview · v0.0.6**
>
> Slime is experimental. The compiler can generate incorrect code. Syntax, libraries, package formats and the native ABI can change without notice. Use trusted inputs and keep production workloads and important data on established tools.

Slime is a systems language for building small native and WebAssembly programs. Write a particle update once, test it on the CPU and run it across a GPU buffer. Ownership and scoped views manage memory without a garbage collector.

[Try the playground](https://robzilla1738.github.io/slime/playground.html) · [Preview guide](docs/v0.0.6-release.md) · [Language reference](docs/spec/00-overview.md) · [Measurements and limits](docs/v0.6-report.md) · [Roadmap](docs/v0.6-roadmap.md)

[Studio](apps/slime_studio/) combines a synthesizer and graphics editor in one HTML file. One development build measured 57,748 bytes compressed with gzip. The same Slime core also targets a Swift host and a CLAP audio plug-in.

## Try Slime from source

Use a recent Rust toolchain with Cargo and a native linker. For the full native and web examples we use Rust 1.100.1, LLVM 23 including Clang and LLD, Node 24.2+ and Python 3.10+.

```sh
git clone https://github.com/robzilla1738/slime.git
cd slime
cargo build --locked --release -p slime-cli
target/release/slime --version
target/release/slime test examples/01_hello_math.slime
target/release/slime test examples/07_cpu_gpu.slime
```

Expect three passing math tests and one particle test. Both commands run on the CPU. In the commands below, use `target/release/slime` wherever you see `slime` if it isn’t on your PATH.

**Which version?** We reset the compiler version during development. [v0.0.6](https://github.com/robzilla1738/slime/releases/tag/v0.0.6) comes after v0.4.0 even though it sorts lower. Select the preview explicitly. Your package version and language edition can stay the same. See [upgrading a project](docs/v0.0.6-release.md#upgrading-a-project).

## Build the seven demos

Run `node tools/build_showcase.mjs` with Node 24.2+ and Python 3.10+ after building the CLI. To test an extracted toolchain and its Wasm particle bindings outside the checkout, run `bash tools/dist/package_toolchain.sh --verify-compute`. Open the five HTML files in `target/showcase/` directly in Chrome or share `target/showcase/Slime-offline-demos.zip`. The [measurement notes](bench/v06/showcase/) include hardware requirements and reproduction steps.

| Demo | Try it | Client bytes, gzip |
|---|---|---:|
| [Apex Vela](apps/apex_vela/) | Drive a three-lap race with stereo sound | 234,158 |
| [Studio](apps/slime_studio/) | Play the synth, edit a preset and switch waveforms | 57,748 |
| [Orbit](apps/orbit/) | Switch 100,003 particles between CPU and GPU mid-flight and compare results | 11,132 |
| [Undertow](apps/fluid/) | Stir 40,960 cells and replay the stroke on either backend | 15,351 |
| [Atlas](apps/atlas/) | Fly through terrain generated as you travel | 24,656 |
| [Relay](apps/relay/) | Play a match in two browser windows | 5,476 |
| [Editor](apps/slime_editor/) | Edit a package with diagnostics from the Slime language server | 23,830 |

Relay and Editor use separate local services. Start Relay with `node apps/relay/server.mjs` or open a trusted project with `node apps/slime_editor/server.mjs packages/rate_limiter`. The [size manifest](bench/v06/showcase/apple-m5-max-sizes.json) counts static assets per file. The services also require Node, and Editor needs the Slime compiler. Project data and session traffic are separate.

## One particle update on CPU and GPU

The [particle example](examples/07_cpu_gpu.slime) defines a pointwise function. A Slime test calls it on a single particle. Shader generation wraps the same function in a compute entry point with a bounds check for the last workgroup.

```slime
@copy
struct Particle {
    pos: vec2,
    vel: vec2,
}

@cpu_gpu
fn advance(p: Particle, @uniform dt: f32) -> Particle {
    let gravity = vec2(0.0, -8.0)
    let v = p.vel + gravity * dt
    Particle { pos: p.pos + v * dt, vel: v }
}

test "particle step" {
    let p = Particle { pos: vec2(0.0, 1.0), vel: vec2(2.0, 0.0) }
    let q = advance(p, 0.25)
    assert q.pos.x == 0.5 && q.pos.y == 0.5 && q.vel.y == -2.0
}
```

Run the source test and the compiler’s map conformance tests from the checkout.

```sh
target/release/slime test examples/07_cpu_gpu.slime
cargo test -p slime-lower --test cpu_gpu_map
```

## Test a checkout with a deterministic clock

No GC, no `'a` lifetimes, `@linear` must-consume handles (`E_LINEAR_UNCONSUMED` if dropped on any path), and repeatable fault injection via `std.sim`:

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

## Rewind & `slime prove`

In the development CLI, a recorded failure can be checked against a typed expected result. For example, if an oversized debit should leave two items in stock, the expected answer is `u32:2`. A candidate returning 999 must fail. A candidate returning normally without a supplied expectation can establish only that the trap disappeared.

Run `bash apps/slime_shop/verify_prove.sh` with the local release binary for the scalar example. The check is specific to the recorded inputs. Add a separate test for a successful debit. Replay coverage depends on the backend and captured inputs. Treat recordings as sensitive application data.

## Catch a double charge

Run `python3 -B bench/v06/diff/run.py target/release/slime` to try the [Shop and Studio walkthrough](docs/behavior-diff.md). It stages both versions in a fresh directory. Slime finds the first extra charge in a history of 196 requests, reduces the case to three purchases and verifies a regression test against both versions. The test also catches a checkout that returns the right success response without updating inventory or the ledger.

For a package you are editing, try `slime test PATH --plan --json`. It runs every test and reports the dependencies it found. Use `slime test PATH --watch --reuse --json` to opt into reusing eligible passes. Compare with `slime test PATH --fresh --all` before relying on the result. See the [test planner measurements](docs/v0.6-report.md#test-planning-preview).

For a compiler error, run `slime context path/to/file.slime:42 --json` or call `slime_context` over MCP. Follow `diagnostic_sites` from the failing expression to the operation that imposed the requirement. For example, Slime can point from an aliased callback to a channel send inside the helper. [See the tested cases and limits](docs/v0.6-report.md#higher-order-aliases-capability-inference-and-agent-diagnostics).

## Check a batch of edits

`slime check . --watch --json` reports changes automatically. If your tool updates several files together, use `slime check . --watch --json --stdin` to control when the checker reads them.

Read the initial JSON line, finish writing and closing all files in the batch, then send `check` followed by LF or CRLF. Read one JSON line before starting the next batch. Each request checks the current files and advances `generation`, even for unchanged inputs. A `check` event reports success. An `error` event lets you repair the files and request another check.

In this mode, file changes alone trigger no output. Closing stdin between requests exits cleanly, even after a diagnostic. Inspect each event for the check result. A malformed or unterminated command exits with a nonzero status. The `--stdin` flag requires both `--watch` and `--json`.

## Rebuild a native library

Run `slime build packages/lens_core --lib --target native --locked --offline --reuse --json` twice with the same compiler and local toolchain. Slime always checks the program, verifies reused outputs and applies current size limits. On a `native_reuse` hit, inspect `native_reuse_basis`. A `mir` hit skips LLVM emission and native tools. An `llvm` hit means the checked program changed but generated identical LLVM. Slime skips object compilation and archiving in that case. Omit `--reuse` for a full build. See [what reuse checks](bench/v06/selection/README.md#native-library-reuse) and [unchanged build timings](bench/v06/w7/README.md#unchanged-native-libraries).

Slime also builds a safe Rust crate with `slime build examples/cartridge_demo --target rust --lib --release --reuse --offline --json -o target/demo-rust`. Use its output directory as a Cargo path dependency. A body-only change can require relinking even when the interface stays the same. The [Rust reuse guide](bench/v06/selection/README.md#rebuilding-a-generated-rust-crate) covers the generated files and how to consume them during a rebuild.

## Rebuild a web module

Run `slime build apps/relay/relay.slime --lib --target web --release --reuse --json -o target/relay-web` twice. A `wasm_reuse` hit skips compiling and linking the module. Slime still checks the source, regenerates bindings and enforces size limits. The same switch works for `--target web-worklet`. See [timings, recovery checks and toolchain requirements](bench/v06/selection/README.md#wasm-backend-reuse).

<details>
<summary>Historical v0.5 results and features</summary>

These numbers describe earlier builds. See the [current report](docs/v0.6-report.md) for the preview.

## Historical v0.5 benchmarks

For latency, size, and token ratios, `< 1.0x` is better; for throughput (`req/s`, `ops/s`) ratios, `> 1.0x` is better. Full commit SHAs, CIs, disclosures, and raw tables live in [docs/v0.5-report.md](docs/v0.5-report.md) and [bench/v05/results/](bench/v05/results/).

| Area | Measured Result |
| :--- | :--- |
| **Core compute vs `-O3` Rust** | `columns<T>` filter `0.32x` macOS / `0.47x` Linux `x86-64-v3` (latency); `W6` Dijkstra `0.95x` (latency); `T06` map bench `0.462x` (latency); `T07` zero-copy JSON/HTTP `0.974x` throughput / `1.026x` latency (`1.060x` throughput author run); `T10` fused iterators **`-3.7%`** insns vs manual loop |
| **Service host & tasks** | `apps/order_service` `GET /health` **`1.028x`** throughput for two Rust HTTP paths, both outside the Slime business logic (`40/40` scenarios, 0 lines JS); `slime-tasks` TCP echo **`0.974x`** throughput vs lock-free pinned Rust; **`50,000` C11 TSan fuzz trials** (`0` races) |
| **Smallest WASM cartridge** | `packages/order_policy --lib --target web --release`: **`766 B` raw / `459 B` gzip** (`0 B` added by v0.5 runtime features) |
| **Incremental recheck (`slime-db`)** | `0.18–0.28 ms` leaf edits at `100k` LOC (macOS); `T09` `1,000` `comptime`-reflected structs `p50=0.814 ms / p95=1.130 ms` |
| **Replay, `prove` & storage** | `256 MiB` CoW seek **`p95 = 0.227 ms`** (`0.766 ms` Cranelift); `200/200` `last-write`; **`90/100` `Fixed` / `0/100` false `Fixed`** in a synthetic Rust ledger harness with an explicit postcondition; `1M` WAL/CoW crash trials in `0.709 s` (`1 GiB` recovery `0.279 ms`) |
| **`0 ULP` math & GPU** | CORE-MATH `f32`/`f64` + `FAsin`/`FAcos` SHA-256 parity across VM/Cranelift/LLVM/`wasm32`; **`40/40` `@gpu` shaders × 4 backends** + M5 Max Metal 3 readback |
| **Blind AI eval (`gemini-helium-xhigh`)** | Held-out `T24` post-pilot **`10/10` first compile/test cycle** (`0` leaks); `T25` check+test **`13.4` vs `246.3 ms`** (`18.4×` faster, HL `0.0558x`, PATH-fixed `n=10`: `0.0579x`, Holm `p=2e-6`); `.slimerun` output tokens **`0.8167x`** (completion parity `19/20` ceiling effect) |

## What's Inside v0.5

- **Memory & abstraction:** `view T` / `mut T` / `from`, `view struct`, `StrSpan`/`ByteSpan`/`StrSpan64`, `Owned<V>`, `columns<T>`/`table<T>`, `@linear`, `dyn Trait`, `Box<dyn Trait>`, stored `Fn`/`FnMut`/`FnOnce`, acyclic `Shared<T>`, operator traits, fused iterator chains, `From` on `?`, and `..prev` struct update.
- **Metaprogramming & text:** fuel-bounded `comptime for f in T.fields` / `T.variants`, `[T; N + 1]` const-generic arithmetic, Edition `0.5` `"{x:.1}"` interpolation, `@no_alloc` `fmt_into`, universal `print`/`println`, `dbg`, `22` embedded `std/*.slime` modules (`1,000,000` wire + `1,000,000` `std.serde` JSON round-trips).
- **Capabilities, concurrency, FFI & cartridges:** `uses`/`with` (private `uses` inference, `run` = OS providers, `test` = `Console`-only sandbox), structured `tasks { spawn { ... } }` borrowing outer `str`/`[T]` views across threads, deterministic `par for`, `Chan<T>`/`Lock<T>`/`AtomicU64`/`AtomicBool`, `Secret<T>` redaction, `stored` tables/maps + `sql_check.<T>`, `embed("...")`, `slime bind` (`@linear` C11 wrappers, `trusted = true`, `links = [...]`, `E0221`), Ed25519 Trust Cards (`24` packages), and 7 cartridge targets (`web`, `web-worklet`, `clap`, `c`, `swift`, `rust`, `windows-x86_64-msvc`).
- **Agent tooling:** `slime context`, `slime guide` ([skills/slime/SKILL.md](skills/slime/SKILL.md)), `slime fix --edition 0.5`, `slime explain codegen`, `slime gpu cost`, `slime dap`, and 11-tool `slime mcp`.

</details>

## Prior Art & Design Lineage

Slime builds directly on ideas proven across modern systems languages and verification tools:

- **Rust:** `Result`/`Option`/`?`, traits, static monomorphization, and CFG/MIR ownership and drop verification.
- **Hylo (Val) & Swift:** Mutable value semantics (`mut`/`take` modes) and the static Law of Exclusivity for zero-GC safety without `'a` lifetime annotations.
- **Odin & ECS engines:** First-class Structure-of-Arrays (`columns<T>`) and generational `table<T>` (`Id<T>`) containers.
- **Austral & Blood:** Opt-in `@linear` must-consume handles, explicit capability injection (`uses`/`with`), and built-in property shrinking / model verification—paired here with plain Git-native files, a single `Result` channel, Naga `@gpu` shaders, and `< 50 KB` multi-host cartridges.
- **TigerBeetle & FoundationDB:** Deterministic simulation testing (`Sim(seed)`, `std.sim`), fault schedules, and invariant-checked crash recovery (`1M` WAL/CoW trials, `10k` cluster sims).
- **Pernosco & `rr`:** Flight-recorded replay, reverse debugging, and `last-write` provenance—extended in Slime with `slime prove` differential edit verification.
- **Slang & WGSL:** Shared CPU/GPU structs and layouts, explicit `@gpu` stages, static barrier/derivative uniformity, and storage-binding exclusivity.

## Documentation

- [Preview guide](docs/v0.0.6-release.md) covers installation, compatibility and known limits.
- [Language reference](docs/spec/00-overview.md) explains syntax, ownership, effects and targets.
- [Behavior diff](docs/behavior-diff.md) walks through finding a change and turning it into a regression test.
- [Agent guide](skills/slime/SKILL.md) and [CI planning](docs/ci-planning.md) describe machine-readable workflows.
- [Contributor handoff](HANDOFF.md) maps the compiler and its verification commands.
- [Distribution](tools/dist/README.md) explains packaging and offline checks.
- [Roadmap](docs/v0.6-roadmap.md) lists goals. The [evidence report](docs/v0.6-report.md) records what has passed and where.

## Build the website

Slime generates the [homepage](site/home.slime), [particle paths](site/light.slime) and [runnable examples](site/examples.slime). Install the Rust WebAssembly target with `rustup target add wasm32-unknown-unknown`. Run `bash tools/build_site.sh` for the website and playground or add `--home-only` for the homepage. Serve the result with `python3 -m http.server 4173 --bind 127.0.0.1 --directory dist/site`.

## License

Dual-licensed under `MIT OR Apache-2.0` (see [LICENSE](LICENSE)).
