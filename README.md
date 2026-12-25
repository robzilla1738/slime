# Slime

**A zero-GC, lifetime-free, data-oriented systems language for sub-megabyte (`< 1,000,000 B`) interactive apps, hazard-checked CPU/GPU compute, real-time `@no_alloc` audio, and universal Engine Cartridges from one codebase.**

> **Slime `v0.4.0` (live on `main` / tag `v0.4.0` [`c5c4381`](https://github.com/robzilla1738/slime/releases/tag/v0.4.0)):** 3/3 GitHub Actions OS CI jobs green (**Linux x86-64** `22/22`, **macOS ARM64**, **Windows x86-64 MSVC** `cl.exe /W4 /WX` + `clang` + COFF `0 B` unassigned), `527/527` macOS workspace tests (`0` clippy warnings), `5/5` perf gate on Linux & macOS, `35/35` `clap-validator` (macOS Mach-O & Linux ELF), `6/6` cross-OS bit-identical `.wasm` digests (LLVM `23.1.8`), `< 10 MB` offline kits (`8.13 MB` Linux / `6.84 MB` macOS), and `10/10` blind agent benchmark via [skills/slime/SKILL.md](skills/slime/SKILL.md). Start with [HANDOFF.md](HANDOFF.md), the [v0.4.0 release report](docs/v0.4-report.md), and the [remaining external/hardware gates](docs/v0.4-remaining.md).

## Live WASM Playground & Showcase

Try Slime directly in your browser with zero installs or servers at **[robzilla1738.github.io/slime](https://robzilla1738.github.io/slime/)** — powered by the real `slime-wasm` compiler, checker, VM, `forall` runner, and Naga WGSL/MSL/HLSL backend compiled to `wasm32-unknown-unknown` (`3,989,154 B` raw / `1,175,396 B` gz-9 on Ubuntu Pages CI; `3,991,677 B` / `1,167,666 B` gz-9 on macOS), featuring **11 interactive examples** and **7 live demos** (Slime Studio, Apex Vela, Lens, Asteroids, Synth Clipper, Physics Lab, and the `766 B` Order Policy).

Rebuild it locally (GitHub Pages deploys from `main` via [.github/workflows/pages.yml](.github/workflows/pages.yml)):

```sh
cargo build -p slime-cli --release
bash tools/build_playground.sh /tmp/slime-site
```

## Why Slime v0.4.0

- **Daily-driver ergonomics with zero GC and zero `'a` lifetimes** — First-class `print`/`println` (including zero-arg `println()` and borrowed `String`), generic trait method calls (`fn f<T: Trait>(x: T)`), non-`Copy` `Vec<T>` place indexing (field reads, writes, borrows, moves), text-keyed `Map<String, V>`/`Set<String>` with zero-alloc `str` lookups, and first-class closure variables.
- **Universal Engine Cartridges (`slime build --lib --target <T>`)** — One locked `.slime` core exports to **Web** (`wasm32 +simd128` + `.d.ts` + `.mjs` + `.wgsl`), **Web `AudioWorklet`** (`SharedArrayBuffer` SPSC ring + non-COOP/COEP MessagePort fallback), **CLAP 1.2** (`clap-validator 0.4.1` `35/35` on macOS & Linux ELF), **C11/C++17** (`.a` + `.h`), **Apple Swift** (`.xcframework` with `Headers/<ModuleC>/` namespacing + zero-alloc structs + MSL pipeline descriptors), **Safe Rust** (zero caller `unsafe`), and **Windows x86-64 MSVC** (verified green on `windows-latest` CI with `cl.exe /W4 /WX`, `clang`, and `0 B` unassigned COFF ledgers in [.github/workflows/ci.yml](.github/workflows/ci.yml)).
- **Data-oriented memory, `columns<T>`, `[T; N]` & `@linear`** — Single ownership with the static Law of Exclusivity (`E0404`). Pair handle-free contiguous SoA **`columns<T>`** (disjoint `cols.project(...)` views + bitmask `retain_mut`) with generational **`table<T>`**, const-generic **`[T; N]`**, recursive **`Vec<Rec<T>>`**, scoped mutable local captures, and opt-in **`@linear`** must-consume handles (`E_LINEAR_UNCONSUMED`).
- **Built-in verification (`0 B` in `--release`)** — Seeded **`forall`** property tests with automatic shrinking, **`slime keep --replay`** regression export, **`std.verify`** bounded model checking, Cranelift **`--jit-verify`** shadow/epoch memory checks, and **`slime explain codegen`** mapping source lines to MIR, traps, allocations, SIMD width, and emitted bytes.
- **Explicit hazard-checked `@gpu(compute)`** — `@workgroup_var` shared memory, `Gpu.workgroup_barrier()` uniformity checks with exact spans (`E_GPU_DIVERGENT_BARRIER`), `gpu_columns<T>`/`gpu_buf<T>` binding exclusivity (`E_GPU_BINDING_ALIAS`), deterministic `slime-vm --gpu-oracle`, and Naga 24 lowering to WGSL / SPIR-V / MSL / HLSL.
- **Sub-millisecond incremental `slime-db` & agent-ready CLI** — Symbol-projection hashing, `slime map`, `slime explain`, and compiler-verified [skills/slime/SKILL.md](skills/slime/SKILL.md) (`31/31` doc blocks checked offline, `0` ignored). On `99,938` LOC (`multi_pkg_warm_loop_100k`), `core_leaf` runs in **`0.28 / 0.42 ms`** (Linux EPYC) and **`0.18 / 0.28 ms`** (macOS M5 Max) `p50 / p95`.

## Headline Verified Metrics (`v0.4.0`)

| Metric | Verified Result |
| :--- | :--- |
| **GitHub Actions CI (`c5c4381`)** | **3/3 OSes GREEN** (`51819363116`): Linux x86-64 (`22/22`), macOS ARM64, Windows x86-64 MSVC (`cl.exe /W4 /WX` + COFF `0 B` unassigned) |
| **Linux x86-64 (`071a07a`)** | **`22/22` PASS** (`183 s`), `perf_gate.sh` **`5/5`**, ASan+LSan **`0` leaks** |
| **macOS ARM64 (`071a07a`)** | **`527/527`** workspace tests (`0` failed, `8` ignored), `SLIME_JIT_VERIFY=1` **`31/31`**, **`0`** clippy warnings, `perf_gate.sh` **`5/5`** |
| **CLAP 1.2 validation** | `clap-validator 0.4.1`: **`35/35` passed**, `0` failed, `0` warnings (macOS Mach-O & Linux ELF) |
| **Cross-OS `.wasm` reproducibility** | **`6/6` bit-identical SHA-256** (LLVM `23.1.8`), **`order_policy.wasm` `766 B`** raw / `459 B` gz-9 (`0 B` unassigned) |
| **Offline `< 10 MB` kits (`v0.4.0`)** | Linux **`8.13 MB`** (`8,129,992 B`, `8a6c0ee`) · macOS **`6.84 MB`** (`6,835,459 B`, `c5c4381`) — [GitHub Release](https://github.com/robzilla1738/slime/releases/tag/v0.4.0) |
| **Slime Studio (3-face flagship)** | **`133.4 KB`** (`133,369 B`) raw / **`42.5 KB`** (`42,548 B`) gz-9 HTML · **`0` RT allocs** Swift/Metal 3 · **`MAE=0.0000`** · **`0 ULP`** Swift==CLAP |
| **Playground (`slime-wasm`)** | **Live** at [robzilla1738.github.io/slime](https://robzilla1738.github.io/slime/) (`HTTP 200`, `13/13` smoke, headless Chrome `0` errors) |
| **Spec & docs hygiene** | `docs/spec/00..05.md` `1,023` lines / `8,387` words · `check_docs_codeblocks.sh` **`31/31`** (`ignore=0`, `legacy_spec_fragments=0`) |

*(All benchmark comparisons carry `public_development`, `formal_claims: false`; see [docs/v0.4-report.md](docs/v0.4-report.md) and [docs/v0.4-remaining.md](docs/v0.4-remaining.md) for honest residuals, losses, and open hardware/custody/study gates.)*

## Flagship Proof: Slime Studio (`apps/slime_studio/`)

One shared `.slime` core and single `slime.lock` (`9c830d26…`, pkg `b4aa26da…`) — polyphonic 8-voice 48 kHz `@no_alloc` synth, SDF/vector scene (`table<T>` + `columns<T>`), undo/redo tape, preset codec, and `@gpu` shaders — ships across three targets with **`0 B` unassigned** on every byte ledger:

| Face | Artifact | Raw Bytes | Gzip-9 Bytes | Verification (`071a07a`, Apple M5 Max) |
| :--- | :--- | ---: | ---: | :--- |
| **Web** (`web` + `web-worklet`) | `dist/slime_studio.html` | **`133,369 B`** | **`42,548 B`** | `web` `31,294 B` / `web-worklet` `34,885 B`; Chrome WebGPU + AudioWorklet, `0` errors |
| **macOS** (`swift` + Metal 3) | `libslime_studio_core.o` | **`20,568 B`** | — | 3.0 s / `360` ticks, `0` misses, `0` alloc delta, `max=96.3 µs` (`1.16%`); `MAE=0.0000` vs WebGPU |
| **Audio** (`clap` 1.2) | `slime_studio_core.clap` | **`52,848 B`** | — | `clap-validator 0.4.1`: `35/35` passed, `0` failed, `0` warnings; `0 ULP` PCM vs Swift |

*(Web vs Swift/CLAP PCM differs by max `5.960e-08` / `10 ULP` due to bundled musl vs Darwin libm `sinf`/`powf`.)*

## Real Numbers: Slime vs Rust `1.100.1` vs Blood `v0.0.22`

`public_development`, `formal_claims: false` (`< 1.0x` favors Slime; checked integer overflow and exact checksum parity). Full tables, 95% CIs, commit tags, and claim limits live in [docs/v0.4-report.md §5](docs/v0.4-report.md#5-benchmarks-slime-vs-rust-11001-vs-blood-v0022).

- **Latest post-`opt-crush` Slime vs Rust (`071a07a`, Linux AMD EPYC):**
  - `W3` (`100k×40`, 10-block): `combined_full` **`0.3680x`** warm / `0.3913x` cold vs `rust_scalar_soa` (`0.9335x` / `0.8280x` vs AoS); `update_only` **`0.2217x`** warm vs `rust_scalar_soa` / **`0.5660x`** vs AoS.
  - `W4 parse_and_decide`: **`1.0273x`** warm / **`0.9759x`** cold (improved from `1.1522–1.167x` at `6483059`!); `decision_kernel_only` **`0.9229x`** warm / **`0.8939x`** cold; `combined_legacy` **`0.9550x`** warm.
  - `W2 columns<T>` 17-stratum: `x86-64-v3` 30-rep **`0.4697x` filter / `0.9024x` combined** (default flags 15-rep `0.4355x / 0.9342x`; earlier `6483059` measured `0.3904x / 0.8001x`).
- **Latest macOS ARM64 post-`opt-crush` (`6f98f18`, [docs/v0.4-opt-ticket-04.md](docs/v0.4-opt-ticket-04.md)):** `W2 columns<T>` **`0.3162x` / `0.8970x`**, `W6` 10-graph GM **`0.9504x`** (beats Rust on 9/10 graphs), `W4 parse_and_decide` `1.0230x–1.0456x` vs Rust (`0.9129x–0.9315x` vs Blood), `W10` DSP `1.0236x–1.0239x`.
- **Three-way Slime vs Rust vs Blood `v0.0.22` (`6483059` Linux 30-block / `647a125` macOS 10-block):** `W3` AoS `combined_full` **`0.6606x`** Linux / **`0.5509x`** macOS vs Blood; freestanding `.wasm` sizes **`2.1x–4.8x` smaller** than Blood on `w2`/`w3`/`w6`/`w10`. Honest gaps: legacy `W2 table<T>` scalar arm (`0%` `2.6062x` Linux / `1.4319x` macOS), `W3 scalar` `combined_full` vs Blood (`1.275x` / `1.017x`), Blood `W7` `blood load` crash on Linux, and partial `W5`/`W8`/`W9` gaps.

## Quick Start

```sh
cargo build --locked -p slime-cli

# 1. Check, test (VM + forall properties + GPU oracle), and inspect codegen
./target/debug/slime check packages/order_policy
./target/debug/slime test apps/slime_studio/core --gpu-oracle
./target/debug/slime explain codegen examples/cartridge_demo --fn integrate_batch --target native --opt speed

# 2. Export Engine Cartridges from one package (pin LLVM 23.x for bit-identical .wasm)
./target/debug/slime build packages/order_policy --lib --target web --release --out /tmp/op_web
./target/debug/slime build packages/order_policy --lib --target c --release --out /tmp/op_c
./target/debug/slime build apps/slime_studio/core --lib --target swift --release --out /tmp/studio_swift
./target/debug/slime build packages/order_policy --lib --target rust --release --out /tmp/op_rust
./target/debug/slime build examples/dsp_cartridge --lib --target clap --release --out /tmp/dsp_clap
./target/debug/slime build examples/dsp_cartridge --lib --target web-worklet --release --out /tmp/dsp_worklet

# 3. Verify Flagship Slime Studio across Web, Swift/Metal 3, and CLAP (macOS)
DURATION=3 bash apps/slime_studio/verify_all.sh
```

## Example 1: Daily-Driver Slime v0.4

`println`, generic trait method calls (`measure<T: Greet>`), non-`Copy` `Vec<Person>` place indexing, text-keyed `Map<String, i32>` with zero-alloc `str` lookup, and closure variables (verified live in the [Playground](https://robzilla1738.github.io/slime/) as `hello_slime`):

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

## Example 2: `columns<T>`, `@linear`, `forall` & `@gpu(compute)`

Handle-free SoA projections with scoped mutable capture, must-consume `@linear` handles, seeded `forall` property tests, and explicit `@workgroup_var` compute shaders:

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

*(More compiler-verified examples live in [skills/slime/SKILL.md](skills/slime/SKILL.md), [docs/spec/00-overview.md](docs/spec/00-overview.md), and the live Playground.)*

## Repository Map

| Path | Contents |
| :--- | :--- |
| [HANDOFF.md](HANDOFF.md) | `v0.4.0` release handoff, Pages URL, final artifacts, post-0.4 roadmap |
| [docs/v0.4-report.md](docs/v0.4-report.md) | Full `v0.4.0` qualification report, exact commit tags, 3-way tables, honest disclosures |
| [docs/v0.4-remaining.md](docs/v0.4-remaining.md) | Completed software gates vs open external/hardware/custody/study gates |
| [docs/spec/00-overview.md](docs/spec/00-overview.md) | Frozen v0.4 specification (`00`–`05`, `1,023` lines, `8,387` words) |
| [skills/slime/SKILL.md](skills/slime/SKILL.md) | Compiler-verified agent & developer guide (`31/31` doc blocks, `10/10` blind benchmark) |
| `crates/` | 17 root crates (16 `unsafe_code = "forbid"`, `slime-cranelift` `deny`) + standalone `slime-wasm` |
| `site/` & `.github/workflows/` | Browser WASM playground (11 examples + 7 live demos), `pages.yml`, `ci.yml` |
| `apps/slime_studio/` | Flagship 3-face cartridge (HTML / Swift-Metal 3 / CLAP 1.2) |
| `apps/`, `packages/`, `examples/` | `lens`, `apex_vela`, `order_service`, `slime_asteroids`, `slime_importer`, `slime_synth`, `order_policy`, `priority_queue`, `owned_index`, `stream_parser`, `dsp_cartridge`, `cartridge_demo` |
| `tools/` & `bench/` | `ci.sh` (22 gates), `perf_gate.sh`, `build_playground.sh`, `check_docs_codeblocks.sh`, `dist/`, `gpu/`, `audio/`, `v03/run_3way.mjs` |
| [docs/v0.3-report.md](docs/v0.3-report.md) · [docs/v0.2-report.md](docs/v0.2-report.md) | Historical v0.3 and v0.2 qualification reports |

## License

Dual-licensed under `MIT OR Apache-2.0` (see [LICENSE](LICENSE)).
