# Slime

**A zero-GC, lifetime-free, data-oriented systems language for sub-megabyte (`< 1,000,000 B`) interactive apps, hazard-checked CPU/GPU compute, real-time `@no_alloc` audio, and universal Engine Cartridges from one codebase.**

> **Status (`codex/v0.4`, RC commit `de99af0`):** `22/22` Linux x86-64 CI gates passing (`172 s`), `6/6` cross-OS bit-identical `.wasm` digests under LLVM `23.1.8`, `10/10` blind agent benchmark via [skills/slime/SKILL.md](skills/slime/SKILL.md). Start with [HANDOFF.md](HANDOFF.md), the [v0.4 RC report](docs/v0.4-report.md) (wins, losses, and exact claim limits), and the [open checklist](docs/v0.4-remaining.md). *(Workspace crate/CLI version banner still reads `0.3.0-dev.2` pending the `v0.4.0` tag bump.)*

## Why Slime v0.4

- **Universal Engine Cartridges (`slime build --lib --target <T>`)** — One locked `.slime` core ships across **Web** (`wasm32 +simd128` + `.d.ts` + `.mjs` loader + `.wgsl`), **Web `AudioWorklet`** (`SharedArrayBuffer` SPSC ring), **CLAP 1.2** (`clap-validator 0.4.1` `35/35` on macOS & Linux ELF), **C11/C++17** (`.a` + `.h`), **Apple Swift** (`.xcframework` + zero-alloc structs + MSL pipeline descriptors), **Safe Rust** (zero caller `unsafe`), and **Windows x86-64 MSVC** (emitter tested; physical MSVC CI runner open).
- **Zero-GC memory, `columns<T>`, `[T; N]` & `@linear`** — Single ownership with the static Law of Exclusivity and zero `'a` lifetimes. Pair handle-free contiguous SoA **`columns<T>`** (disjoint `cols.project(...)` views + bitmask `retain_mut`) with generational **`table<T>`**, const-generic **`[T; N]`**, recursive heap-backed **`Vec<Rec<T>>`**, scoped mutable local captures, and opt-in **`@linear`** must-consume handles (`E_LINEAR_UNCONSUMED`).
- **Built-in verification (`0 B` in `--release`)** — Seeded **`forall`** property tests with automatic shrinking, **`slime keep --replay`** regression export, **`std.verify`** bounded model checking, Cranelift **`--jit-verify`** shadow/epoch memory checks, and **`slime explain codegen`** mapping source lines to MIR, traps, allocations, SIMD width, and emitted bytes.
- **Explicit hazard-checked `@gpu(compute)`** — `@workgroup_var` shared memory, `Gpu.workgroup_barrier()` uniformity checking (`E_GPU_DIVERGENT_BARRIER`), `gpu_columns<T>`/`gpu_buf<T>` binding exclusivity (`E_GPU_BINDING_ALIAS`), deterministic `slime-vm --gpu-oracle`, and Naga 24 lowering to WGSL / SPIR-V / MSL / HLSL.
- **Sub-10 ms incremental loop & agent-ready CLI** — Symbol-projection hashing in `slime-db`, `slime map`, `slime explain`, and compiler-verified [skills/slime/SKILL.md](skills/slime/SKILL.md) (`29/29` doc code blocks checked offline, `0` ignored).

## Browser WASM Playground & Showcase

Rebuild the zero-server in-browser playground (`crates/slime-wasm` + `site/`) locally — real checker, VM, `forall` runner, and Naga WGSL/MSL/HLSL compiler compiled to `wasm32-unknown-unknown` (`3,882,727 B` raw / `1,132,280 B` gz-9 in `manifest.json`), with **10 interactive examples** plus live embedded demos (Slime Studio, Apex Vela, Lens, Asteroids, Synth, Physics, Order Policy):

```sh
cargo build -p slime-cli --release
bash tools/build_playground.sh /tmp/slime-site
```

GitHub Pages deployment is wired in [.github/workflows/pages.yml](.github/workflows/pages.yml) (triggers on push to `main`). The earlier v0.2/preview playground URL was [slime-wasm.frosty-kid-6682.chatgpt.site](https://slime-wasm.frosty-kid-6682.chatgpt.site).

## Flagship Proof: Slime Studio (`apps/slime_studio/`)

One shared `.slime` core and single `slime.lock` (`4dff408b…`) — polyphonic 8-voice 48 kHz `@no_alloc` synth, SDF/vector scene (`table<T>` + `columns<T>`), undo/redo tape, preset codec, and `@gpu` shaders — ships as three targets with **`0 B` unassigned** on every byte ledger:

| Face | Artifact | Raw Bytes | Gzip-9 Bytes | Verification (`647a125`, Apple M5 Max) |
| :--- | :--- | ---: | ---: | :--- |
| **Web** (`web` + `web-worklet`) | `dist/slime_studio.html` | **`126,224 B`** | **`41,373 B`** | Chrome WebGPU + AudioWorklet+SAB, `THD+N=-98.06 dB`, `0` errors |
| **macOS** (`swift` + Metal 3) | `libslime_studio_core.o` | **`20,688 B`** | — | 30 s RT soak `3,600` ticks, `0` misses, `0` alloc delta; `MAE=0.0000` pixels vs WebGPU |
| **Audio** (`clap` 1.2) | `slime_studio_core.clap` | **`52,848 B`** | — | `clap-validator 0.4.1`: `35/35` passed, `0` failed, `0` warnings; `0 ULP` PCM vs Swift |

*(Web vs Swift/CLAP PCM differs by max `5.960e-08` / `10 ULP` due to bundled musl vs Darwin libm `sinf`/`powf`.)*

## Real Numbers: Slime vs Rust `1.100.1` vs Blood `v0.0.22`

`public_development`, `formal_claims: false` (`< 1.0x` favors Slime; checked integer overflow and exact checksum parity in all three languages). Full tables, 95% CIs, and claim limits are in [docs/v0.4-report.md §5](docs/v0.4-report.md#5-three-way-benchmarks-slime-vs-rust-11001-vs-blood-v0022).

- **Wins (`W2 columns<T>` & `W3`):**
  - Handle-free `W2 columns<T>` 17-stratum Linux x86-64 (`6483059`): **`0.3904x` filter / `0.8001x` combined** vs Rust (beats Rust on all 17 strata). macOS ARM64 (`647a125`): **`0.3118x` filter / `0.9002x` combined**.
  - `W3` particles (`100k×40`, `x86-64-v3` 30-block Linux): `update_only` **`0.1185x` vs Rust / `0.9745x` vs Blood**; `combined_full` vs AoS **`0.6365x` vs Rust / `0.6606x` vs Blood**. macOS `apple-m1`: `update_only` **`0.2092x` vs Rust**, `W3` AoS **`0.5509x` vs Blood**.
  - `W4` macOS `parse_and_decide`: **`0.9087–0.9196x` vs Blood**; `W2` handle `50%`/`100%`: **`0.5137–0.7514x` / `0.2757–0.3813x` vs Rust**.
  - Freestanding `.wasm` size (raw B): `w3` `6,737` vs Blood `32,029`; `w2` `10,763` vs `32,294`; `w6` `2,993` vs `12,462`; `w10` `1,302` vs `5,777`.
- **Honest losses & gaps:**
  - `W4 parse_and_decide` vs Rust: `1.1522–1.167x` (Linux) / `1.0136–1.0392x` (macOS).
  - Legacy `W2 table<T>` scalar arm (`0% all_dead`): `2.6062x` vs Rust (Linux) / `1.4319x` (macOS) — use `columns<T>` when entity handles are not needed.
  - `W10` 48 kHz DSP micro-bench: `1.015–1.0713x` vs Rust (`1.0132–1.1031x` vs Blood).
  - `W3 scalar` `combined_full` vs Blood: `1.275x` (Linux) / `1.017x` (macOS); Blood `W7` `blood load` crashed on Linux; external held-out draw custody, Windows MSVC runner, non-CPU Vulkan/D3D12, audible/Linux/Windows audio, and human studies remain open ([docs/v0.4-remaining.md](docs/v0.4-remaining.md)).

## Quick Start

```sh
cargo build --locked -p slime-cli

# 1. Check, test (VM + forall properties + GPU oracle), and inspect codegen
./target/debug/slime check packages/order_policy
./target/debug/slime test apps/slime_studio/core --gpu-oracle
./target/debug/slime explain codegen examples/cartridge_demo --fn integrate_batch --target native --opt speed

# 2. Export Engine Cartridges from one package (LLVM 23.x recommended for bit-identical .wasm)
./target/debug/slime build packages/order_policy --lib --target web --release --out /tmp/op_web
./target/debug/slime build packages/order_policy --lib --target c --release --out /tmp/op_c
./target/debug/slime build examples/dsp_cartridge --lib --target clap --release --out /tmp/dsp_clap
./target/debug/slime build examples/dsp_cartridge --lib --target web-worklet --release --out /tmp/dsp_worklet

# 3. Verify Flagship Slime Studio across Web, Swift/Metal 3, and CLAP (macOS)
DURATION=30 bash apps/slime_studio/verify_all.sh
```

## Example: Shared CPU Columns & `@gpu` Shader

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

*(Verified offline examples for `columns<T>`, `[T; N]`, `@linear`, `@gpu(compute)` barriers, `forall`, and `std.verify` live in [skills/slime/SKILL.md](skills/slime/SKILL.md) and [docs/spec/00-overview.md](docs/spec/00-overview.md).)*

## Key Highlights Verified at `de99af0`

- **CI & Safety:** Linux `22/22` (`172 s`, `100k` fuzz `6/6+7/7`, ASan+LSan `0` leaks, `check_jit_asan.sh` `5/5`, `SLIME_JIT_VERIFY=1` `32/32`); macOS `20/22` non-X11; `check_docs_codeblocks.sh` `29/29` (`0` ignored).
- **Cross-OS Reproducibility:** `6/6` bit-identical `.wasm` SHA-256 across Linux x86-64 and macOS ARM64 with LLVM `23.1.8` / `rustc 1.100.1` (`order_policy` `766 B`, `priority_queue` `2,993 B`, `owned_index` `13,550 B`, `stream_parser` `24,615 B`, `dsp_cartridge` `13,609 B`, `slime_studio_core` `32,433 B`, all `0 B` unassigned); offline kits Linux `7,803,970 B` & macOS `6,541,854 B`.
- **Services & Incremental `slime-db`:** W5 `order_service` `40/40` eligible (`0` errors, `0` latency misses `<= 100 ms`; 5-min endurance `mainWasmKiB` `0.00 B/req`, `writerHeapKiB` `+72.85 B/req` residual disclosed); `multi_pkg_warm_loop_100k` (`99,938` LOC Linux EPYC) `core_leaf=4.41 ms`, `app_leaf=5.64 ms`, `body=5.38 ms`, `1,000/1,000` cold parity.
- **Audio & 120 Hz GPU:** Quiet CoreAudio 48 kHz (`--output-gain 0.0`) `78,759` callbacks / `0` misses / `0` allocs (`1.39%–1.71%` max budget); 10-min physical Metal 3 120 Hz `71,996` frames / `119.99 fps` / `gpu_over_8_33ms=0` (`4.641%` `CVDisplayLink` jitter disclosed); Vulkan Lavapipe `deviceType="CPU"` readback PASS.

## Repository Map

| Path | Contents |
| :--- | :--- |
| [HANDOFF.md](HANDOFF.md) | Cold-start guide, commit traceability, verification commands |
| [docs/v0.4-report.md](docs/v0.4-report.md) | Complete v0.4 RC report, 3-way tables, GPU/audio matrix, honest disclosures |
| [docs/v0.4-remaining.md](docs/v0.4-remaining.md) | Completed checks vs open residuals, hardware, custody, and human-study gates |
| [docs/spec/00-overview.md](docs/spec/00-overview.md) | Frozen v0.4 specification (`00`–`05`, `975` lines, `7,701` words, ~15.4 pages) |
| [skills/slime/SKILL.md](skills/slime/SKILL.md) | Compiler-verified agent & developer guide (`10/10` blind benchmark) |
| `crates/` | 17 root crates (16 `unsafe_code = "forbid"`, `slime-cranelift` `deny`) + standalone `slime-wasm` |
| `site/` & `.github/workflows/pages.yml` | Zero-server browser WASM playground (10 examples + live demos) & Pages CI |
| `apps/slime_studio/` | Flagship 3-face cartridge (HTML / Swift-Metal 3 / CLAP 1.2) |
| `apps/`, `packages/`, `examples/` | `lens`, `apex_vela`, `order_service`, `slime_asteroids`, `slime_importer`, `slime_synth`, `order_policy`, `priority_queue`, `owned_index`, `stream_parser`, `dsp_cartridge`, `cartridge_demo` |
| `tools/` & `bench/` | `ci.sh` (22 gates), `perf_gate.sh`, `build_playground.sh`, `check_docs_codeblocks.sh`, `dist/`, `gpu/`, `audio/`, `v03/run_3way.mjs` |
| [docs/v0.3-report.md](docs/v0.3-report.md) · [docs/v0.2-report.md](docs/v0.2-report.md) | Historical v0.3 and v0.2 qualification reports |

## License

Dual-licensed under `MIT OR Apache-2.0` (see [LICENSE](LICENSE)).
