# Slime

**A blazing-fast, memory-safe, zero-GC, data-oriented systems language for building <1 MB native desktop apps, web apps, games, creative tools, audio/DSP, and drop-in WASM/C libraries—with unified CPU+GPU shaders, built-in SoA tables, no lifetime annotations, and ~3 ms live hot-swap.**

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
        p.life -= dt
        p.life > 0.0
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

## Measured v0.1 Highlights

*(Full methodology, hardware notes, and honest known limitations in [docs/benchmarks.md](docs/benchmarks.md).)*

- **Tiny freestanding WebAssembly (`-Oz`, zero libc):**
  - Compute kernel (`energy_lib.wasm`): **154 B** raw / **153 B** gzip
  - Full GPU game (`apps/slime_asteroids/main.slime`): **534 B** raw / **344 B** gzip `.wasm` (**48,792 B** single-file playable `.html` with Naga shaders + HUD)
  - 48 kHz DSP synth (`apps/slime_synth/main.slime`): **1,807 B** raw / **1,061 B** gzip `.wasm` (**49,990 B** single-file `.html`)
  - Drop-in physics library (`examples/05_web_physics_lib.slime`): **1,749 B** raw / **971 B** gzip `.wasm` + generated `.d.ts`/`.mjs`
  - Embeddable N-body/spring library (`apps/slime_physics_widget/lib.slime`): **3,056 B** raw / **1,558 B** gzip `.wasm` + generated `.d.ts`/`.mjs`
- **Unified CPU + GPU:** Single `.slime` files compile directly through **Naga 24** (`ValidationFlags::all()`) to **WGSL**, **SPIR-V**, **MSL**, and **HLSL** with zero-copy SoA column pruning (`02_particle_arena`: 28 B stride, `vel` pruned).
- **Fast live hot-swap:** Warm single-function **Cranelift JIT** recompile + atomic dispatch-table swap in **~2.3–4.2 ms median** (unoptimized debug build).
- **Full verified suite:** **`./tools/ci.sh` 8/8 gates**, **105/105** Rust workspace tests across **16 crates**, **23/23** live `slime test` runs across all 8 `examples/` + `apps/` files, **1,000/1,000** VM == native `-O3` differential fuzz, **200/200** negative fuzz, clean **ASan+UBSan** native SoA table run, and **10,000-input** adversarial parser fuzz.

## Why Slime

- **Zero-GC value semantics + SoA `table<T>`:** Single ownership, `@copy` POD types, call-site `mut`, static **Law of Exclusivity**, deterministic RAII drops, and first-class Structure-of-Arrays tables indexed by generational `Id<T>` handles (`retain_mut`, `pair_mut`, `for_each_pair_mut`). No tracing GC and no `'a` lifetime annotations.
- **One language for CPU and GPU:** Pure `@no_alloc` functions compile directly via **Naga IR** to **WGSL**, **SPIR-V**, **MSL**, and **HLSL** with compile-time checked `std140`/`std430` layouts and pruned SoA vertex columns.
- **Explicit capabilities, single error channel:** Side effects use `needs { ... }` / `provide { ... }` with static monomorphization (zero runtime dispatch overhead). Errors use `Result<T, E>` + `Option<T>` + `?`—no exceptions and no separate `fails` keyword.
- **Checked by default & hard budgets:** Integer overflow traps identically in debug and release builds (explicit `.wrapping_*` / `.saturating_*` / `.checked_*` ops). Transitive `@no_alloc`, `@budget(binary_kb <= N)`, `@budget(gzip_kb <= N)`, and `@budget(frame_ms <= N)` turn bloat and regressions into build gates.
- **Drop-in adoption:** Build standalone `<1 MB` native/WebGPU executables or export typed **TypeScript + WASM** (`--lib --target web`) and **C11/C++17 ABI** (`--lib --target c`) libraries with zero runtime dependencies.
- **Fast dev loop (`slime dev` + LSP):** Incremental definition-addressed `slime-db` caching, full LSP 3.17 server (`slime lsp`), VS Code extension, and `~3 ms` single-function Cranelift hot-swap.

## Quickstart Commands

```sh
# Run all 8 toolchain, runtime, editor & 16-crate workspace checks
./tools/ci.sh

# Build the unified `slime` CLI (15 commands)
cargo build -p slime-cli

# Check, format, run & test
./target/debug/slime check examples/02_particle_arena.slime
./target/debug/slime test examples/01_hello_math.slime
./target/debug/slime test apps/slime_asteroids/main.slime
./target/debug/slime test apps/slime_synth/main.slime
./target/debug/slime test examples/04_landing_flight.slime

# Inspect GPU SoA column pruning & Naga shader outputs
./target/debug/slime inspect draw examples/02_particle_arena.slime

# Build a <1 MB WebGPU/WASM single-file interactive app + Naga shaders
./target/debug/slime build apps/slime_asteroids/main.slime --target web --emit-shaders --bundle-html --out /tmp/slime_asteroids_web

# Build drop-in <2 KB gzipped TS/WASM physics libraries & check size budgets
./target/debug/slime build apps/slime_physics_widget/lib.slime --lib --target web --out /tmp/slime_widget_web
./target/debug/slime build examples/05_web_physics_lib.slime --lib --target web --out /tmp/slime_physics05_web
./target/debug/slime size /tmp/slime_asteroids_web/main.wasm --gzip-budget-kb 15
./target/debug/slime size /tmp/slime_widget_web/lib.wasm --gzip-budget-kb 50
```

## All 15 `slime` CLI Commands

| Command | Purpose |
| :--- | :--- |
| `slime new <name> [--template app\|game\|lib]` | Scaffold a new Slime project |
| `slime check <file> [--json]` | Parse, resolve, and type/safety-check source |
| `slime fmt <file> [--check]` | Format source canonically (or verify formatting) |
| `slime run <file> [--fn F] [--arg T:V] [--backend vm\|jit\|native] [--json]` | Compile and execute a Slime function |
| `slime test <file> [--filter PAT] [--json]` | Run all `test "name" { ... }` blocks in `slime-vm` |
| `slime build <file> [--target native\|web\|c] [--lib] [--out DIR] [--emit-llvm] [--emit-shaders] [--bundle-html] [--budget-kb N] [--gzip-budget-kb N] [--json]` | Build native, WebAssembly, shader, single-file HTML, or C-ABI output |
| `slime size <binary> [--budget-kb N] [--gzip-budget-kb N] [--json]` | Inspect WASM or ELF binary section & function size breakdown |
| `slime inspect draw <file> [--json]` | Inspect SoA draw bindings, pruned columns & Naga shaders |
| `slime query <file> <kind> [--offset N] [--json]` | Incremental `slime-db` semantic queries for IDEs & agents |
| `slime dev <file> [--fn F] [--once\|--watch] [--max-reloads N] [--json]` | Live Cranelift hot-swap + Naga shader reload |
| `slime lsp` | Run Slime LSP 3.17 language server over stdio |
| `slime replay <file> --tape T [--tick N] [--init F] [--step F] [--params F] [--json]` | Opt-in: replay a `.tape` and inspect tick `N` |
| `slime branch <orig> --tape T --after N --candidate C [--observe F] [--json]` | Opt-in: branch from tick `N` onto edited code & trace diff |
| `slime compare <orig> <edited> --tape T [--after N] [--observe F] [--json]` | Opt-in: diff baseline vs edited outcome over a `.tape` |
| `slime keep <orig> --tape T --candidate C --after N --out OUT.slime [--observe F]` | Opt-in: emit a runnable `.slime` regression test |

## Opt-In Deterministic Replay & Verification

Most libraries and kernels never touch history and link **zero** recorder or snapshot code into release builds. When a simulation, game, or DSP pipeline opts into `@world` + `@step` + typed `@params`, Slime's flat pointer-free memory and explicit capabilities let you record tiny input streams (`Tape<I>`), inspect past ticks, branch onto edited code or parameters, pinpoint exact write-trace divergences, and pin scenarios as regression tests—using strict **0-based ticks** (`state[0]` is initial state; `inputs[t]` transitions `state[t] -> state[t + 1]`):

```slime
let base = simulate(launch(), braking_at(12u32), ticks: 40, params: original_params())
let mut experiment = base.branch(after: 12u32)?
experiment.set_params(floor_params())?
let outcome = experiment.run(28u32)?

let diff = base.diff(outcome, |s| s.speed)?.expect("expected divergence")
assert diff.tick == 13u32 && diff.left == 16 && diff.right == 14
```

## Repository Layout

| Path | Contents |
| :--- | :--- |
| [docs/spec/](docs/spec/00-overview.md) | Frozen v0.1 language specification (`00-overview` through `05-interop-and-budgets`) |
| [docs/architecture.md](docs/architecture.md) | Compiler pipeline, 16-crate workspace map, MIR design, trap ABI & verification strategy |
| [docs/benchmarks.md](docs/benchmarks.md) | Reproduced sizes, latencies, fuzzing evidence & honest known v0.1 limitations |
| `crates/` | 16 Rust crates: `slime-diagnostics`, `slime-syntax`, `slime-hir`, `slime-check`, `slime-lower`, `slime-mir`, `slime-vm`, `slime-cranelift`, `slime-llvm`, `slime-gpu`, `slime-replay`, `slime-interop`, `slime-db`, `slime-lsp`, `slime-stdlib`, `slime-cli` |
| `std/` | Pure Slime standard library: `math.slime`, `color.slime`, `ui.slime`, `audio.slime`, `physics2d.slime` |
| `apps/` | 3 flagship apps: `slime_asteroids` (GPU game), `slime_synth` (48 kHz DSP + shader), `slime_physics_widget` (drop-in `<2 KB gz` web physics lib) |
| `examples/` | 5 golden `.slime` specs (`01_hello_math`, `02_particle_arena`, `03_audio_synth`, `04_landing_flight`, `05_web_physics_lib`) |
| `runtime/` | `slime-rt-web` (`slime_host.mjs`, `run_wasm.mjs`, `slime_app.mjs` interactive shell), `slime-rt-c`, `slime-rt-native` (`.ppm`/`.png`/`.wav` headless host) |
| `editors/vscode-slime/` | Zero-dependency VS Code extension (TextMate grammar + LSP 3.17 client) |
| `tools/` | `check_env.sh`, `bundle_web.mjs`, `validate_editor.mjs`, `ci.sh` |

## License

Dual-licensed under `MIT OR Apache-2.0` (see [LICENSE](LICENSE)).