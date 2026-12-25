# Slime

[Open the public WebAssembly playground](https://slime-wasm.frosty-kid-6682.chatgpt.site) · Development preview with physics, Asteroids, a silent synth scope and order policy. Rebuild with `bash demos/build.sh /tmp/slime-playground` after building the debug CLI.

**A fast, memory-safe, zero-GC, data-oriented systems language for building sub-megabyte (`< 1,000,000 B`) native desktop apps, web apps, games, creative tools, audio/DSP, and drop-in WASM or C libraries from one codebase.**

*(Full v0.2 engineering report, matched optimized Rust benchmarks including losses, and safety catalogue in [docs/v0.2-report.md](docs/v0.2-report.md).)*

**v0.3 is in development.** The `0.3.0-dev.2` work is on [`codex/v0.3` in draft PR #1](https://github.com/robzilla1738/slime/pull/1). Start with the [handoff](HANDOFF.md), [remaining work by ticket](docs/v0.3-remaining.md), [v0.2.0 compatibility & migration](docs/v0.3-compat.md), and [platform & shader matrix](docs/v0.3-platforms.md). The five call and borrowing defects in [docs/v0.3-open-call-order.md](docs/v0.3-open-call-order.md) were fixed at `9986c29`. The v0.2.0 comparison reference is `70c5170`.

## Four Ways to Use Slime Today

All four workflows run directly from the shipped `slime` binary (`cargo build -p slime-cli`) with zero GC, zero `'a` lifetime annotations, and verified outputs:

```sh
# 1. Build & run a 31 KB live Linux x86-64 X11 native desktop game (0 private shared libs)
./target/debug/slime build apps/slime_asteroids/main.slime --target native --window --release --budget-bytes 1000000 --out /tmp/slime_ast_native

# 2. Build the exact same app as a 52.8 KB single-file WebGPU/Canvas2D --release web app (0 dev/HUD/tape code)
./target/debug/slime build apps/slime_asteroids/main.slime --target web --release --emit-shaders --bundle-html --budget-bytes 1000000 --out /tmp/slime_ast_web

# 3. Export a 1.17 KB WASM (709 B gz) / 3.83 KB C11 static library for existing TS, C11, or C++17 projects
./target/debug/slime build packages/order_policy --lib --target web --release --emit-iface --out /tmp/slime_op_web
./target/debug/slime build packages/order_policy --lib --target c --release --out /tmp/slime_op_c

# 4. Write, test & build an ordinary multi-package program with slime.toml (generates SHA-256 slime.lock; pass --locked --offline afterward)
./target/debug/slime check apps/slime_importer
./target/debug/slime test packages/order_policy
./target/debug/slime test apps/slime_importer
./target/debug/slime build apps/slime_importer --target native --release --out /tmp/slime_imp
```

## Example: Shared CPU + GPU Code

```slime
@copy
struct Particle {
    pos: vec2,
    vel: vec2,
    life: f32 where self >= 0.0,
    color: vec4,
}

@no_alloc
fn step_particles(mut particles: table<Particle>, dt: f32) {
    particles.retain_mut(|mut p| {
        p.pos += p.vel * dt
        if p.life <= dt { return false }
        p.life -= dt
        true
    })
}

@gpu(vertex)
fn particle_vert(
    p: Particle,
    @uniform view_proj: mat4,
    @builtin(vertex_index) vi: u32,
) -> ParticleVarying {
    let quad = [vec2(-1.0, -1.0), vec2(1.0, -1.0), vec2(-1.0, 1.0), vec2(1.0, 1.0)]
    let pos = p.pos + quad[vi % 4u32] * 4.0
    ParticleVarying {
        clip_pos: view_proj * vec4(pos, 0.0, 1.0),
        color: vec4(p.color.rgb, clamp(p.color.a * p.life, 0.0, 1.0)),
    }
}

@gpu(fragment)
fn particle_frag(input: ParticleVarying) -> @location(0) vec4 {
    input.color
}
```

## Measured v0.2 Highlights (Decimal Bytes, `1 MB = 1,000,000 B`)

*(Full tables, methodology, honest losses, and limitations in [docs/v0.2-report.md](docs/v0.2-report.md) and [docs/benchmarks.md](docs/benchmarks.md).)*

- **Real dual-target flagship (`apps/slime_asteroids/main.slime`, `3/3` tests):**
  - Live Linux x86-64 X11 native `--window --release`: **`31,160 B`** stripped (`14,164 B` gz, 0 private libs — `libX11`, `libm`, `libc` only)
  - Shipping Web `--release`: **`10,702 B`** raw / **`5,215 B`** gz `.wasm`, **`52,819 B`** single-file `.html` (`18,402 B` gz, 0 dev/tape/scrub/HUD code), Naga WGSL/SPIR-V/MSL/HLSL + validated `AppDescriptor`
- **Other apps & shared packages:**
  - `apps/slime_synth/main.slime`: v0.2 report recorded **`1,807 B`** `.wasm` / **`39,476 B`** `.html` / **`16,464 B`** native (pre-`powf` fix; v0.3 links musl `powf`, `13,240 B` `.wasm` on macOS arm64 without `wasm-opt`, built with `--target web --release` — see [v0.3-compat.md](docs/v0.3-compat.md))
  - `apps/slime_physics_widget/lib.slime`: **`3,056 B`** (`1,567 B` gz) `.wasm` / **`5,662 B`** C `liblib.a`
  - `packages/order_policy`: **`1,174 B`** (`709 B` gz) `.wasm` / **`3,832 B`** C `.a` — verified across Slime CLI, C11, C++17, and Web/Node
  - `apps/slime_importer`: **`16,752 B`** (`14,520 B` stripped) native CLI + **`32/32`** bounded-failure & lost-reply matrix
- **Live X11 native size ladder (`tools/measure_native_ladder.sh`, stripped):** `14,360 B` startup → `14,720 B` window → `18,808 B` triangle → `22,912 B` SoA table + text.
- **Matched optimized Rust vs. Slime (`bench/results.json`, checked overflow in both):**
  - Wins: `particles_100k_40ticks` vs Rust AoS (**`8.200 ms` vs `12.059 ms`, 32.0% faster**).
  - Ties: 48 kHz 4-voice DSP (`1.014×` at 128f, `1.002×` at 256f).
  - Honest losses: `particles` vs hand-written Rust SoA (**`1.190×`**), `retain_filter_50k` (**`1.455×` AoS / `1.359×` SoA**), `order_policy_100k` (**`1.348×`**).
- **Real-time DSP & live editing (`slime-cranelift --release`):** `0` underruns / `0` allocs at 64/128/256f (`p99` `0.031`/`0.060`/`0.216 ms`); epoch-pinned live body edit **`p50 = 0.487 ms` (`p95 = 0.564 ms`)**; atomic swap `0.009 ms`.
- **Historical v0.2 CI and verification** — **`./tools/ci.sh` 10/10 gates**, **17 Rust crates** (`16` `#![forbid(unsafe_code)]`; all `unsafe` isolated in `crates/slime-cranelift/src/trampoline.rs`), **1,000/1,000** VM == native `-O3` differential fuzz, **200/200** negative fuzz, **10,000-input** parser fuzz, and **25-step** warm == cold multi-package test.

## All 17 `slime` CLI Commands

| Command | Purpose |
| :--- | :--- |
| `slime vendor <package> --into <client>` | Install a pinned source package offline |
| `slime new <name> [--template app\|game\|lib]` | Scaffold a new Slime project |
| `slime check <file\|pkg> [--locked] [--offline] [--json]` | Parse, resolve, and type/safety-check source or package |
| `slime upgrade-diff OLD NEW [--consumer DIR]... [--repin] [--json]` | Check package changes and consumers (exit `3` on breakage) |
| `slime fmt <file> [--check]` | Format source canonically (or verify formatting) |
| `slime run <file> [--fn F] [--arg T:V] [--backend vm\|jit\|native] [--json]` | Compile and execute a Slime function |
| `slime test <file\|pkg> [--filter PAT] [--locked] [--offline] [--json]` | Run all `test "name" { ... }` blocks in `slime-vm` |
| `slime build <file\|pkg> [--target native\|web\|c] [--lib] [--window] [--release\|--dev] [--debug] [--opt size\|speed] [--simd128] [--host-allocator] [--locked] [--offline] [--emit-iface] [--out DIR] [--emit-llvm] [--emit-shaders] [--bundle-html] [--budget-bytes N] [--gzip-budget-bytes N] [--budget-kib N] [--gzip-budget-kib N] [--json]` | Build native/X11, WebAssembly, shader, single-file HTML, or C-ABI output |
| `slime size <binary> [--ledger] [--why --source FILE --target native\|web] [--diff OLD] [--budget-bytes N] [--gzip-budget-bytes N] [--budget-kib N] [--gzip-budget-kib N] [--json]` | Inspect decimal bytes, 7-category attribution ledger, or build diff |
| `slime inspect layout <file\|pkg> --type NAME [--target native\|web] [--json]` | Inspect CPU/ABI/SoA/GPU struct or enum field layout |
| `slime inspect draw <file> [--json]` | Inspect SoA draw bindings, pruned columns & Naga shaders |
| `slime query <file\|pkg> explain-allocation [--fn NAME] [--offset N] [--json]` | Explain shortest allocation path for `@no_alloc` |
| `slime query <file> <kind> [--offset N] [--json]` | Incremental `slime-db` semantic queries for IDEs & agents |
| `slime dev <file> [--fn F] [--once\|--watch] [--max-reloads N] [--json]` | Live Cranelift hot-swap + Naga shader reload |
| `slime lsp` | Run Slime LSP 3.17 language server over stdio (workspace + overlays) |
| `slime replay <file> --tape T [--tick N] [--init F] [--step F] [--params F] [--json]` | Opt-in: replay a `.tape` and inspect tick `N` |
| `slime branch <orig> --tape T --after N --candidate C [--observe F] [--json]` | Opt-in: branch from tick `N` onto edited code & trace diff |
| `slime compare <orig> <edited> --tape T [--after N] [--observe F] [--json]` | Opt-in: diff baseline vs edited outcome over a `.tape` |
| `slime keep <orig> --tape T --candidate C --after N --out OUT.slime [--observe F]` | Opt-in: emit a runnable `.slime` regression test |

## Opt-In Developer Tools (`--dev` Only)

Libraries, CLIs, DSP kernels, and `--release` builds link **zero** recorder or snapshot machinery. Programs that opt into `@world` + `@step` + typed `@params` during development can record `Tape<I>` input streams, inspect past ticks, branch onto edited code, pinpoint write-trace divergences, and export regression tests—strictly excluded when compiling with `--release` (see [docs/spec/04-capabilities-and-worlds.md](docs/spec/04-capabilities-and-worlds.md)).

## Repository Layout

| Path | Contents |
| :--- | :--- |
| [HANDOFF.md](HANDOFF.md) | v0.3 checkout, ticket evidence and regression commands |
| [Remaining work](docs/v0.3-remaining.md) | Open defects, independent reviews and candidate checks |
| [v0.2→v0.3 compat](docs/v0.3-compat.md) | Side-by-side `70c5170` vs v0.3 build, waveform, ABI & migration guide |
| [Platforms & shaders](docs/v0.3-platforms.md) | Separate generation, compilation, execution & display evidence matrix |
| [docs/v0.2-report.md](docs/v0.2-report.md) | Ticket 12 v0.2 report: closure table, byte ledger, Rust benchmarks, safety catalogue & v0.3 gaps |
| [docs/spec/](docs/spec/00-overview.md) | Language specification (`00-overview` through `05-interop-and-budgets`) |
| [docs/architecture.md](docs/architecture.md) | 17-crate workspace, target ABI and current CI coverage |
| [docs/benchmarks.md](docs/benchmarks.md) | Reproduced sizes, latencies, fuzzing evidence & limitations |
| `crates/` | 17 Rust crates: `slime-diagnostics`, `slime-syntax`, `slime-hir`, `slime-check`, `slime-lower`, `slime-pkg`, `slime-mir`, `slime-vm`, `slime-cranelift`, `slime-llvm`, `slime-gpu`, `slime-replay`, `slime-interop`, `slime-db`, `slime-lsp`, `slime-stdlib`, `slime-cli` |
| `std/` | [Standard library](docs/v0.3-stdlib.md) including collections, UTF-8, CSV and JSON |
| `packages/` | `order_policy`, `lens_core`, `owned_index`, `priority_queue`, `stream_parser` |
| `apps/` | `slime_asteroids` (dual-target X11 + Web), `slime_synth`, `slime_physics_widget`, `slime_importer`, `lens`, `order_service`, `apex_vela` |
| `bench/` | Historical results, [v0.3 comparison method](docs/v0.3-method.md), workload contracts, harness and evidence |
| `examples/` | 6 `.slime` examples (`01_hello_math` through `06_indexed_mesh`; `04_landing_flight` is a replay test fixture) |
| `runtime/` | `slime-rt-web` (`slime_host.mjs`, `slime_app_release.mjs`, `slime_app.mjs`), `slime-rt-c`, `slime-rt-native` (headless + live X11) |
| `editors/vscode-slime/` | Zero-dependency VS Code extension (TextMate grammar + LSP 3.17 client) |
| `tools/` | `check_env.sh`, `bundle_web.mjs`, `measure_native_ladder.sh`, `validate_editor.mjs`, `ci.sh` |

## License

Dual-licensed under `MIT OR Apache-2.0` (see [LICENSE](LICENSE)).