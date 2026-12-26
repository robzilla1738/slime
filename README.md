# Slime

Slime is a zero-GC, lifetime-free systems language that delivers native speed, unified `@gpu` + full-stack apps from one codebase, and `.slimerun` flight recording so every crash can be rewound to its exact cause and proved fixed (`slime prove`).

Try it in your browser at **[robzilla1738.github.io/slime](https://robzilla1738.github.io/slime/)**, which runs the real `slime-wasm` compiler, ownership checker, deterministic VM, Naga shader pipeline, and interactive `.slimerun` Rewind & Prove Playground (`site/`) on `Edition 0.5`.

## Install

```sh
# 1-command installer (macOS arm64/x86_64, Linux arm64/x86_64)
curl -fsSL https://github.com/robzilla1738/slime/releases/latest/download/install.sh | sh

# Homebrew / winget manifests live under tools/dist/
# Offline < 15 MiB toolchain tarball: bash tools/dist/package_toolchain.sh --verify

# Or build from source (pin LLVM 23.x + rustc 1.100.1 for bit-identical .wasm)
git clone --branch main https://github.com/robzilla1738/slime.git && cd slime
cargo build --locked --release -p slime-cli
```

## 25-Line Checkout & Deterministic `Sim` Test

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

Every crash in `slime run`, `slime test`, or `slime dev` saves a secret-scrubbed `.slimerun` archive (default `--release` links `0 B` of recorder code; opt in with `--release --record`). Query the mutating step and prove a 1-line fix against the recorded run (exact output from `./target/debug/slime` on `8b99f97`):

```console
$ slime run shop_bug.slime --fn remaining_stock --arg u32:2 --arg u32:5 --save-run crash.slimerun
error: vm trap IntegerOverflow (1): 2 - 5 overflowed u32 (saved .slimerun: crash.slimerun)

$ slime query crash.slimerun last-write --target result
last-write @ step #1 task 0 in remaining_stock (shop_bug.slime:2:5) 0000000000000000000000000000000000000000 -> 32202d2035206f766572666c6f77656420753332

$ slime prove crash.slimerun --source shop_bug.slime
STILL BROKEN (crash.slimerun) @ step #2: 2 - 5 overflowed u32 (orig=shop_bug.slime:2:5 new=shop_bug.slime:2:5)

$ slime prove crash.slimerun --source shop_fix.slime
FIXED (crash.slimerun): 0 capability calls matched, 0 sim schedules passed
```

The interactive Rewind & Prove tab in `site/` (default landing preset `slimerun_rewind`) runs the same flow client-side in WebAssembly. Also try `bash apps/slime_shop/verify_prove.sh` or `slime mcp` (11 stdio tools for coding agents).

## Headline Benchmarks

For latency, size, and token ratios, `< 1.0x` is better; for throughput (`req/s`, `ops/s`) ratios, `> 1.0x` is better. Full commit SHAs, CIs, disclosures, and raw tables live in [docs/v0.5-report.md](docs/v0.5-report.md) and [bench/v05/results/](bench/v05/results/).

| Area | Measured Result |
| :--- | :--- |
| **Core compute vs `-O3` Rust** | `columns<T>` filter `0.32x` macOS / `0.47x` Linux `x86-64-v3` (latency); `W6` Dijkstra `0.95x` (latency); `T06` map bench `0.462x` (latency); `T07` zero-copy JSON/HTTP `0.974x` throughput / `1.026x` latency (`1.060x` throughput author run); `T10` fused iterators **`-3.7%`** insns vs manual loop |
| **Pure-Slime service & tasks** | `apps/order_service` `GET /health` **`1.028x`** throughput vs baseline Rust (`40/40` scenarios, 0 lines JS); `slime-tasks` TCP echo **`0.974x`** throughput vs lock-free pinned Rust; **`50,000` C11 TSan fuzz trials** (`0` races) |
| **Smallest WASM cartridge** | `packages/order_policy --lib --target web --release`: **`766 B` raw / `459 B` gzip** (`0 B` added by v0.5 runtime features) |
| **Incremental recheck (`slime-db`)** | `0.18–0.28 ms` leaf edits at `100k` LOC (macOS); `T09` `1,000` `comptime`-reflected structs `p50=0.814 ms / p95=1.130 ms` |
| **Replay, `prove` & storage** | `256 MiB` CoW seek **`p95 = 0.227 ms`** (`0.766 ms` Cranelift); `200/200` `last-write`; **`90/100` `Fixed` / `0/100` false `Fixed`**; `1M` WAL/CoW crash trials in `0.709 s` (`1 GiB` recovery `0.279 ms`) |
| **`0 ULP` math & GPU** | CORE-MATH `f32`/`f64` + `FAsin`/`FAcos` SHA-256 parity across VM/Cranelift/LLVM/`wasm32`; **`40/40` `@gpu` shaders × 4 backends** + M5 Max Metal 3 readback |
| **Blind AI eval (`gemini-helium-xhigh`)** | Held-out `T24` post-pilot **`10/10` first compile/test cycle** (`0` leaks); `T25` check+test **`13.4` vs `246.3 ms`** (`18.4×` faster, HL `0.0558x`, PATH-fixed `n=10`: `0.0579x`, Holm `p=2e-6`); `.slimerun` output tokens **`0.8167x`** (completion parity `19/20` ceiling effect) |

## What's Inside v0.5

- **Memory & abstraction:** `view T` / `mut T` / `from`, `view struct`, `StrSpan`/`ByteSpan`/`StrSpan64`, `Owned<V>`, `columns<T>`/`table<T>`, `@linear`, `dyn Trait`, `Box<dyn Trait>`, stored `Fn`/`FnMut`/`FnOnce`, acyclic `Shared<T>`, operator traits, fused iterator chains, `From` on `?`, and `..prev` struct update.
- **Metaprogramming & text:** fuel-bounded `comptime for f in T.fields` / `T.variants`, `[T; N + 1]` const-generic arithmetic, Edition `0.5` `"{x:.1}"` interpolation, `@no_alloc` `fmt_into`, universal `print`/`println`, `dbg`, `22` embedded `std/*.slime` modules (`1,000,000` wire + `1,000,000` `std.serde` JSON round-trips).
- **Capabilities, FFI & cartridges:** `uses`/`with` (`run` = OS providers, `test` = `Console`-only sandbox), `slime bind` (`@linear` C11 wrappers, `trusted = true`, `links = [...]`, `E0221`), Ed25519 Trust Cards (`24` packages), and 7 cartridge targets (`web`, `web-worklet`, `clap`, `c`, `swift`, `rust`, `windows-x86_64-msvc`).
- **Agent tooling:** `slime context`, `slime guide` ([skills/slime/SKILL.md](skills/slime/SKILL.md)), `slime fix --edition 0.5`, `slime explain codegen`, `slime gpu cost`, `slime dap`, and 11-tool `slime mcp`.

## Prior Art & Design Lineage

Slime builds directly on ideas proven across modern systems languages and verification tools:

- **Rust:** `Result`/`Option`/`?`, traits, static monomorphization, and CFG/MIR ownership and drop verification.
- **Hylo (Val) & Swift:** Mutable value semantics (`mut`/`take` modes) and the static Law of Exclusivity for zero-GC safety without `'a` lifetime annotations.
- **Odin & ECS engines:** First-class Structure-of-Arrays (`columns<T>`) and generational `table<T>` (`Id<T>`) containers.
- **Austral & Blood:** Opt-in `@linear` must-consume handles, explicit capability injection (`uses`/`with`), and built-in property shrinking / model verification—paired here with plain Git-native files, a single `Result` channel, Naga `@gpu` shaders, and `< 50 KB` multi-host cartridges.
- **TigerBeetle & FoundationDB:** Deterministic simulation testing (`Sim(seed)`, `std.sim`), fault schedules, and invariant-checked crash recovery (`1M` WAL/CoW trials, `10k` cluster sims).
- **Pernosco & `rr`:** Flight-recorded replay, reverse debugging, and `last-write` provenance—extended in Slime with `slime prove` differential edit verification.
- **Slang & WGSL:** Shared CPU/GPU structs and layouts, explicit `@gpu` stages, static barrier/derivative uniformity, and storage-binding exclusivity.

## Documentation & Map

- **[docs/v0.5-report.md](docs/v0.5-report.md)** — Complete v0.5 verification matrix, commit SHAs, benchmarks, disclosures, and open external/hardware gates.
- **[docs/spec/00-overview.md](docs/spec/00-overview.md)** — 6-chapter Slime v0.5 specification (`32+` compiler-verified code blocks, `ignore = 0`).
- **[skills/slime/SKILL.md](skills/slime/SKILL.md)** — Embedded coding-agent guide (`slime guide`, `< 6,000` est. tokens).
- **[HANDOFF.md](HANDOFF.md)** — Current workspace layout, architecture, and verification commands.
- `crates/` (24 workspace crates + standalone `crates/slime-wasm`), `std/` (22 modules), `packages/` (24 packages), `apps/` (`slime_studio`, `order_service`, `slime_shop`, `apex_vela`, `lens`, ...), `site/` (Rewind & Prove Playground), `tools/` (`dist/` installers, CI, perf gates), `bench/v05/`.

## License

Dual-licensed under `MIT OR Apache-2.0` (see [LICENSE](LICENSE)).
