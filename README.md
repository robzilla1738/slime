# Slime

**A zero-GC, lifetime-free, data-oriented systems language for sub-megabyte (`< 1,000,000 B`) interactive apps, hazard-checked CPU/GPU compute, real-time `@no_alloc` audio, and universal Engine Cartridges from one codebase.**

Try Slime right in your browser at **[robzilla1738.github.io/slime](https://robzilla1738.github.io/slime/)** — running the real `slime-wasm` compiler, ownership checker, deterministic VM, `forall` property runner, and Naga WGSL/MSL/HLSL shader backend client-side with **11 interactive examples** and **7 live demos** (Slime Studio, Apex Vela, Lens, Asteroids, Synth Clipper, Physics Lab, and the `766 B` Order Policy).

## Why Slime

- **Memory safety without GC or `'a` lifetimes** — Single ownership, `@copy` POD types, explicit `mut`/`take` call-site modes, deterministic MIR RAII drops (including recursive containers), opt-in `@linear` must-consume handles (`E_LINEAR_UNCONSUMED`), and the static Law of Exclusivity (`E0404`).
- **Universal Engine Cartridges (`slime build --lib --target <T>`)** — One locked `.slime` package exports zero-glue bundles for **Web** (`wasm32 +simd128` + `.d.ts` + `.mjs` + `.wgsl`), **Web `AudioWorklet`** (`SharedArrayBuffer` SPSC ring + MessagePort fallback), **CLAP 1.2** (`clap-validator` `35/35`), **C11/C++17** (`.a` + `.h`), **Apple Swift** (`.xcframework` + zero-alloc structs + Metal pipeline descriptors), **Safe Rust** (`#![forbid(unsafe_code)]` caller), and **Windows x86-64 MSVC** (`.lib`/`.obj` + `.h` + `.hlsl`).
- **First-class SoA `columns<T>` & generational `table<T>`** — Pair handle-free dense SoA `columns<T>` (`cols.project(...)` disjoint column views + SIMD-friendly `retain_mut`) with generational `table<T>` (`Id<T>`), const-generic `[T; N]`, non-`Copy` `Vec<T>` place indexing, text-keyed `Map`/`Set` with zero-alloc `str` lookups, and first-class closures.
- **Explicit hazard-checked `@gpu(compute)`** — Shared CPU/GPU structs and math, SoA unread-column pruning, `@workgroup_var` shared memory, static barrier uniformity (`E_GPU_DIVERGENT_BARRIER`), storage buffer exclusivity (`E_GPU_BINDING_ALIAS`), deterministic `slime-vm --gpu-oracle` race checking, and Naga 24 lowering to WGSL, SPIR-V, MSL, and HLSL.
- **Explicit `uses`/`with` capabilities & zero-cost verification** — Side effects declare `uses { Gpu, Audio, Clock, ... }` and specialize statically via `with { ... } { ... }`; errors use a single `Result<T, E>` + `Option<T>` + `?` channel. Built-in seeded `forall` shrinking, `slime keep --replay`, `std.verify` bounded model checking, and `--jit-verify` compile down to `0 B` in `--release`.
- **Sub-millisecond incremental engine & glass-box tooling** — Plain Git-native files backed by per-field symbol-projection hashing in `slime-db` (`0.18–0.28 ms` leaf edits at `100k` LOC on Apple Silicon; `0.28–0.42 ms` on Linux x86-64), Cranelift live hot-swap, `slime explain codegen`, `slime size --why` (`0 B` unassigned byte ledgers), and compiler-verified [skills/slime/SKILL.md](skills/slime/SKILL.md).

## Flagship Proof: Slime Studio (`apps/slime_studio/`)

One shared `.slime` core — 8-voice 48 kHz `@no_alloc` polyphonic synth, SDF/vector scene (`table<T>` + `columns<T>`), undo/redo tape, binary preset codec, and `@gpu` shaders — compiles to three host targets from a single `slime.lock` with `0 B` unassigned on every byte ledger:

| Target Face | Emitted Artifact | Raw Bytes | Gzip-9 Bytes | Verified Properties |
| :--- | :--- | ---: | ---: | :--- |
| **Web** (`web` + `web-worklet`) | `dist/slime_studio.html` | **`133,369 B`** | **`42,548 B`** | `web` `31,294 B` / `web-worklet` `34,885 B`; Chrome WebGPU + AudioWorklet |
| **macOS** (`swift` + Metal 3) | `libslime_studio_core.o` | **`20,568 B`** | — | `0` real-time heap allocations, `max=96.3 µs` callback (`1.16%` budget), `MAE=0.0000` vs WebGPU |
| **Audio** (`clap` 1.2) | `slime_studio_core.clap` | **`52,848 B`** | — | `clap-validator 0.4.1`: `35/35` passed, `0` warnings; `0 ULP` PCM parity vs Swift |

## Performance: Slime vs Rust

Checked integer overflow and exact checksum parity stay active in both languages (`< 1.0x` means Slime runs in less elapsed time than `-O3` Rust):

- **Dense particle simulation (`W3`, `100k × 40` ticks, Linux x86-64):** **`0.37x`** full run (`0.22x` update kernel) vs scalar SoA Rust; **`0.93x`** warm / **`0.83x`** cold vs idiomatic AoS Rust.
- **SoA predicate & compaction (`W2 columns<T>`, 17 survival strata):** **`0.32x`** filter / **`0.90x`** combined on macOS ARM64; **`0.47x`** filter / **`0.90x`** combined on Linux `x86-64-v3`.
- **Graph priority-queue Dijkstra (`W6`, 10-graph suite, macOS ARM64):** **`0.95x`** geometric mean (faster than Rust on 9 of 10 graphs).
- **Streaming CSV/policy & 48 kHz DSP (`W4`, `W10`):** Within **`0.98x–1.03x`** of `-O3` Rust while emitting freestanding `.wasm` cartridges down to **`766 B` raw / `459 B` gz-9** (`order_policy.wasm`, bit-identical SHA-256 across Linux x86-64 and macOS ARM64 under LLVM 23).

Full benchmark tables, 95% confidence intervals, residuals, and multi-language comparisons live in [docs/v0.4-report.md](docs/v0.4-report.md) and [docs/v0.4-remaining.md](docs/v0.4-remaining.md).

## Quick Start

```sh
cargo build --locked -p slime-cli

# 1. Check, test (VM + forall properties + GPU race oracle), and inspect codegen
./target/debug/slime check packages/order_policy
./target/debug/slime test apps/slime_studio/core --gpu-oracle
./target/debug/slime explain codegen examples/cartridge_demo --fn integrate_batch --target native --opt speed

# 2. Package Engine Cartridges from one codebase
./target/debug/slime build packages/order_policy --lib --target web --release --out /tmp/op_web
./target/debug/slime build packages/order_policy --lib --target c --release --out /tmp/op_c
./target/debug/slime build apps/slime_studio/core --lib --target swift --release --out /tmp/studio_swift
./target/debug/slime build packages/order_policy --lib --target rust --release --out /tmp/op_rust
./target/debug/slime build examples/dsp_cartridge --lib --target clap --release --out /tmp/dsp_clap
./target/debug/slime build examples/dsp_cartridge --lib --target web-worklet --release --out /tmp/dsp_worklet

# 3. Rebuild the in-browser WASM Playground locally
cargo build -p slime-cli --release
bash tools/build_playground.sh /tmp/slime-site
```

## Example 1: Daily-Driver Slime

`println`, generic trait method calls (`measure<T: Greet>`), non-`Copy` `Vec<Person>` place indexing, text-keyed `Map<String, i32>` with zero-alloc `str` lookup, and closure variables:

```slime
trait Greet {
    fn score(self) -> i32
}

struct Person {
    name: String,
    age: i32,
}

impl Greet for Person {
    fn score(self) -> i32 {
        self.age + self.name.len().to_i32()
    }
}

fn measure<T: Greet>(item: T) -> i32 {
    item.score()
}

pub fn main() -> i32 {
    println("Hello, Slime!")

    let mut people: Vec<Person> = Vec.new()
    people.push(Person { name: String.from("alice"), age: 30 })
    people.push(Person { name: String.from("bob"), age: 25 })
    people[0usize].age = 31
    print("first person: ")
    println(people[0usize].name)

    let mut scores: Map<String, i32> = Map.new()
    scores.insert(String.from("alice"), measure(people[0usize]))
    let bonus = 6
    let apply_bonus = |x: i32| x + bonus
    let total = match scores.get("alice") {
        .Some(v) => apply_bonus(v),
        .None => 0,
    }
    print("score with bonus = ")
    println(total)
    total
}

test "hello slime daily-driver features" {
    assert main() == 42
}
```

## Example 2: `columns<T>`, `@linear`, `forall`, `uses` & `@gpu(compute)`

Handle-free SoA projections, must-consume `@linear` handles, explicit `uses { Gpu }` capabilities, seeded `forall` property tests, and hazard-checked `@workgroup_var` compute shaders:

```slime
@copy
struct Particle {
    pos: vec2,
    vel: vec2,
    life: f32 where self >= 0.0,
}

fn integrate(mut pv: columns<Particle, pos>, vv: columns<Particle, vel>, dt: f32) {
    let n = pv.len()
    for i in 0usize..n {
        pv.pos[i] = pv.pos[i] + vv.vel[i] * dt
    }
}

@linear
struct Tx { id: i32 }

impl Tx {
    fn commit(take self) -> i32 {
        let Tx { id } = self
        id
    }
}

@gpu(compute)
@workgroup_size(64)
fn tiled_scale(
    @builtin(local_invocation_id) lid: vec3u,
    @builtin(global_invocation_id) gid: vec3u,
    @storage(read) input: gpu_buf<f32>,
    @storage(read_write) output: gpu_columns<f32>,
) {
    @workgroup_var var tile: [f32; 64]
    let li = lid.x
    let gi = gid.x
    tile[li] = input[gi]
    Gpu.workgroup_barrier()
    output[gi] = tile[li] * 2.0f32
}

fn dispatch_scale(input: gpu_buf<f32>, output: gpu_columns<f32>) uses { Gpu } {
    Gpu.dispatch(tiled_scale, [1u32, 1u32, 1u32], input, output)
}

test "columns, linear tx, and forall property" (forall a: i32, b: i32) {
    let mut cols = columns.<Particle>.with_capacity(2u32)
    cols.push(Particle { pos: vec2(1.0, 2.0), vel: vec2(4.0, 6.0), life: 1.0 })
    cols.push(Particle { pos: vec2(0.0, 0.0), vel: vec2(1.0, 1.0), life: 0.0 })
    integrate(mut cols.project(pos), cols.project(vel), 0.5)
    let mut dropped = 0
    cols.retain_mut(|mut p| {
        if p.life > 0.0 { true } else { dropped += 1; false }
    })
    assert cols.len() == 1usize && dropped == 1
    assert Tx { id: 42 }.commit() == 42
    assert a.wrapping_add(b) == b.wrapping_add(a)
}
```

## Design Lineage & Prior Art

Slime builds openly on ideas proved across modern systems languages while combining them around a distinct compiler architecture:

- **Rust:** `Result`/`Option`/`?`, traits, static monomorphization, and CFG/MIR ownership and drop verification (`crates/` is written in Rust with `unsafe_code = "forbid"` across 16 of 17 workspace crates).
- **Hylo (Val) & Swift:** Mutable value semantics (`mut`/`take` parameter modes) and the static Law of Exclusivity for zero-GC memory safety without `'a` lifetime annotations.
- **Odin & ECS engines:** First-class Structure-of-Arrays (`columns<T>`) and generational `table<T>` (`Id<T>`) storage.
- **Austral & Blood:** Opt-in `@linear` must-consume resource handles, explicit capability injection (`uses`/`with`), and built-in property shrinking and model verification—while Slime diverges sharply toward plain Git-native source files, a single value-based `Result` error channel, unified Naga `@gpu` shaders, static transitive `@no_alloc` real-time DSP, and `< 50 KB` multi-host Engine Cartridges.

## Repository Map

| Path | Contents |
| :--- | :--- |
| [docs/spec/00-overview.md](docs/spec/00-overview.md) | Language specification (`00`–`05`, 100% compiler-verified code blocks) |
| [skills/slime/SKILL.md](skills/slime/SKILL.md) | Compiler-verified developer & coding-agent guide |
| [HANDOFF.md](HANDOFF.md) · [docs/v0.4-report.md](docs/v0.4-report.md) | Release verification matrix, exact commit traceability, and open hardware/study gates ([docs/v0.4-remaining.md](docs/v0.4-remaining.md)) |
| `crates/` | 17 root compiler crates + standalone `crates/slime-wasm` browser engine |
| `site/` & `.github/workflows/` | Browser WASM Playground (11 examples + 7 live demos), `ci.yml` (Linux, macOS, Windows MSVC), `pages.yml` |
| `apps/slime_studio/` | Flagship 3-face Engine Cartridge (WebGPU+AudioWorklet HTML / Swift+Metal 3 / CLAP 1.2) |
| `apps/`, `packages/`, `examples/` | `slime_gp`, `apex_vela`, `lens`, `order_service`, `slime_asteroids`, `slime_importer`, `slime_synth`, `order_policy`, `priority_queue`, `owned_index`, `stream_parser`, `dsp_cartridge`, `cartridge_demo` |
| `tools/` & `bench/` | `ci.sh`, `perf_gate.sh`, `build_playground.sh`, `check_docs_codeblocks.sh`, `validate_editor.mjs`, and benchmark suites |

## License

Dual-licensed under `MIT OR Apache-2.0` (see [LICENSE](LICENSE)).
