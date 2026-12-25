---
name: slime
description: Write, inspect, test, debug, and package Slime (.slime) code using the compiler-verified syntax, exclusivity rules, columns<T>/table<T>, @no_alloc, @gpu, stdlib, and Engine Cartridge build targets.
---

# Slime Agent Guide

Slime is a zero-GC, lifetime-free, data-oriented systems language targeting native binaries, freestanding WebAssembly (`wasm32`), Naga-compiled GPU shaders, real-time `@no_alloc` audio, and multi-host Engine Cartridges.

Every `slime` code block below is compiled, executed, or checked for its exact error code by `tools/check_docs_codeblocks.sh` in CI.

## 1. Non-Negotiable Syntax Rules

- **No `::` separator:** use `.` for module paths, associated functions, and enum variants (`Option.None`, `columns.<Particle>.new()`). Rejects `::` with `E0008`.
- **Optional semicolons** at newlines. Keep binary operators at the end of the previous line; method chains may start with `.`.
- **34 keywords:** `assert break capability const continue else enum extern false fn for if impl in let loop match mod mut needs provide pub return self Self struct take test trait true type use where while`.
- **No** `'a` lifetimes, `unsafe`, `null`, `nil`, `fails`, `try`, `catch`, `throw`, `class`, `extends`, or `as`.
- **Numeric defaults & casts:** unsuffixed ints default to `i32` (explicit suffixes: `i8 i16 i32 i64 isize u8 u16 u32 u64 usize`); unsuffixed floats default to `f32` (`f32`/`f64`). No implicit numeric widening or narrowing — convert explicitly (`.to_i32()`, `.to_u32()`, `.to_f32()`, `u8.try_from(x)`).
- **Checked arithmetic everywhere** (debug and release trap with `OVERFLOW = 1` / `DIV_ZERO = 2`). Use `.wrapping_add`, `.saturating_sub`, or `.checked_mul` explicitly when desired.
- **Explicit generic calls** use `.<T>`: `columns.<Particle>.with_capacity(16u32)`.
- **Call-site passing modes:** `x: T` (read view), `mut x: T` (caller writes `f(mut x)` or `E0406`), `take x: T` (move ownership).
- **Single error channel:** `Result<T, E>` + `Option<T>` + `?` (`E0313` on mismatch). `match` must be exhaustive (`E0312`).
- **`where` refinements:** put `where` before `= default` on struct fields (`life: f32 where self >= 0.0 = 1.0`). Non-bool predicate is `E0501`.

```slime,run
@copy
struct Sample {
    value: i32,
    gain: f32 where self >= 0.0 = 1.0,
}

enum ParseErr {
    Negative,
}

fn checked_positive(x: i32) -> Result<Sample, ParseErr> {
    if x < 0 {
        return Err(ParseErr.Negative)
    }
    Ok(Sample { value: x, gain: 1.0 })
}

fn double_positive(x: i32) -> Result<i32, ParseErr> {
    let s = checked_positive(x)?
    Ok(s.value.wrapping_add(s.value))
}

test "result and checked arithmetic" {
    match double_positive(21) {
        Ok(v) => { assert v == 42 },
        Err(_) => { assert false },
    }
    match double_positive(-1) {
        Ok(_) => { assert false },
        Err(ParseErr.Negative) => {},
    }
}
```

## 2. Law of Exclusivity (`E0404`)

An exclusive `mut` access cannot overlap any other live read or write to the same place:
- Allowed: disjoint struct fields (`step(mut w.a, mut w.b)`), disjoint `columns<T>.project(...)` subsets, distinct literal array indices (`a[0]`, `a[2]`), `pair_mut` / `for_each_pair_mut`.
- Rejected: same root aliased (`E0404`), overlapping mutable `columns<T>` projections (`E0404`), structural mutation inside `for ... in` (`E0403`), overlapping range loans (`E_ALIAS_CONFLICT`).

```slime,compile_fail(E0404)
fn swap_i32(mut a: i32, mut b: i32) {
    let tmp = a
    a = b
    b = tmp
}

pub fn bad() -> i32 {
    let mut x = 10
    swap_i32(mut x, mut x)
    x
}
```

## 3. `columns<T>` vs `table<T>`

Choose **`columns<T>`** for handle-free dense SoA layout (particles, DSP voices, telemetry, predicate filtering): parallel `[Field]` arrays + `len` + `capacity` with zero slot map, reverse index, free list, or generation checks. Access individual columns through a bound projection (`let pv = cols.project(pos); pv.pos[i]`), a `columns<T, field>` parameter, or full rows via `for p in cols` / `cols.get(i)`.

Choose **`table<T>`** when you need stable generational **`Id<T>`** handles across removals and reordering (`insert`/`try_insert`, `get`, `with_mut`, `remove`, `swap_remove`, `pair_mut`, `for_each_pair_mut`).

Convert explicitly with `t.into_columns()` and `c.into_table()` (moves source; `E0407` on reuse).

```slime,run
@copy
struct Particle {
    pos: vec2,
    vel: vec2,
    life: f32,
}

fn integrate(mut pv: columns<Particle, pos>, vv: columns<Particle, vel>, dt: f32) {
    let n = pv.len()
    for i in 0usize..n {
        pv.pos[i] = pv.pos[i] + vv.vel[i] * dt
    }
}

fn damp(mut vv: columns<Particle, vel>, factor: f32) {
    let n = vv.len()
    for i in 0usize..n {
        vv.vel[i] = vv.vel[i] * factor
    }
}

test "columns disjoint projections and retain_mut" {
    let mut cols = columns.<Particle>.with_capacity(4u32)
    cols.push(Particle { pos: vec2(1.0, 2.0), vel: vec2(4.0, 6.0), life: 1.0 })
    cols.push(Particle { pos: vec2(0.0, 0.0), vel: vec2(1.0, 1.0), life: 0.0 })
    integrate(mut cols.project(pos), cols.project(vel), 0.5)
    damp(mut cols.project(vel), 0.5)
    cols.retain_mut(|mut p| p.life > 0.0)
    assert cols.len() == 1usize
    let pv = cols.project(pos)
    let vv = cols.project(vel)
    assert pv.pos[0u32].x == 3.0
    assert vv.vel[0u32].y == 3.0
}
```

Overlapping mutable projections are rejected statically with `E0404`, and reading an unprojected field is rejected with `E0306`:

```slime,compile_fail(E0404)
@copy
struct Particle {
    pos: vec2,
    vel: vec2,
    life: f32,
}

fn pair(mut a: columns<Particle, pos, vel>, mut b: columns<Particle, vel, life>) {}

pub fn bad() {
    let mut cols = columns.<Particle>.new()
    pair(mut cols.project(pos, vel), mut cols.project(vel, life))
}
```

Generational `table<T>` with `@no_alloc` `try_insert` and disjoint `for_each_pair_mut`:

```slime,run
@copy
struct Unit {
    x: f32,
    hp: i32,
}

test "table handles and pair_mut" {
    let mut units = table.<Unit>.with_capacity(4u32)
    let id_a = match units.try_insert(Unit { x: 1.0, hp: 10 }) {
        Ok(id) => id,
        Err(_) => {
            assert false
            return
        }
    }
    let _id_b = match units.try_insert(Unit { x: 2.0, hp: 10 }) {
        Ok(id) => id,
        Err(_) => {
            assert false
            return
        }
    }
    units.for_each_pair_mut(|mut a, mut b| {
        a.hp = a.hp.saturating_sub(1)
        b.hp = b.hp.saturating_sub(1)
    })
    match units.get(id_a) {
        Some(u) => { assert u.hp == 9 },
        None => { assert false },
    }
}
```

## 4. Transitive `@no_alloc`

`@no_alloc` proves zero heap allocations across the entire transitive call graph.
- Allowed: `try_push`, `try_insert`, `retain_mut`, `pair_mut`, `for_each_pair_mut`, fixed arrays, stack values.
- Rejected: `new`, `with_capacity`, `reserve`, `push`, `insert`, `into_table`, growing `Vec`/`String`/`Map` (`E_ALLOC_IN_NO_ALLOC`), and unverified indirect calls (`E_INDIRECT_IN_NO_ALLOC`).
- Trace the exact shortest allocation chain with `slime query <file> explain-allocation --fn <NAME>`.

```slime,compile_fail(E_ALLOC_IN_NO_ALLOC)
@copy
struct Sample {
    x: f32,
}

@no_alloc
pub fn bad(mut cols: columns<Sample>) {
    cols.push(Sample { x: 1.0 })
}
```

## 5. Unified CPU + GPU Shaders (`@gpu`)

`@gpu(vertex|fragment|compute)` functions are pure, `@no_alloc`, non-recursive (`E_GPU_RECURSION`), with empty `needs { }` (`E_GPU_EFFECT`). Naga lowers them to WGSL, SPIR-V, MSL, and HLSL.
- Legal types: `bool`, `i32`, `u32`, `f32`, `vec2/3/4*`, `mat2/3/4`, fixed arrays `[T; N]`, legal `@copy` structs, `@storage(read|read_write)` slices, and `@binding(group, slot)` textures/samplers.
- `@uniform` uses `std140` (16-byte struct/array rounding); `@storage` uses `std430`. Verify offsets with `slime inspect layout <file> --type <T>` and bindings/pruned columns with `slime inspect draw <file>`.
- Both `table<T>` and `columns<T>` bind directly to `Gpu.draw_instanced` and `@gpu(compute)` with automatic unused-column pruning.

```slime
@copy
struct Camera {
    view_proj: mat4,
    time: f32,
}

@copy
struct Particle {
    pos: vec2,
    vel: vec2,
    life: f32 where self >= 0.0,
    color: vec4,
}

@copy
struct ParticleVarying {
    @builtin(position) clip_pos: vec4,
    @location(0) uv: vec2,
    @location(1) color: vec4,
}

@copy
struct SimUniform {
    dt: f32,
    count: u32,
}

@no_alloc
fn fade_color(color: vec4, alpha_scale: f32) -> vec4 {
    vec4(color.rgb, clamp(color.a * alpha_scale, 0.0, 1.0))
}

@gpu(vertex)
fn particle_vert(
    p: Particle,
    @uniform cam: Camera,
    @builtin(vertex_index) vi: u32,
) -> ParticleVarying {
    let corners = [
        vec2(-1.0, -1.0),
        vec2(1.0, -1.0),
        vec2(-1.0, 1.0),
        vec2(1.0, 1.0),
    ]
    let uv = corners[vi % 4u32]
    let world_pos = p.pos + uv * 4.0
    ParticleVarying {
        clip_pos: cam.view_proj * vec4(world_pos, 0.0, 1.0),
        uv,
        color: fade_color(p.color, clamp(p.life, 0.0, 1.0)),
    }
}

@gpu(fragment)
fn particle_frag(input: ParticleVarying) -> @location(0) vec4 {
    let falloff = clamp(1.0 - input.uv.len_sq(), 0.0, 1.0)
    fade_color(input.color, falloff)
}

@gpu(compute)
@workgroup_size(64, 1, 1)
fn integrate_particles(
    @builtin(global_invocation_id) gid: vec3u,
    @uniform cfg: SimUniform,
    @storage(read_write) pos: [vec2],
    @storage(read) vel: [vec2],
) {
    let i = gid.x
    if i >= cfg.count { return }
    pos[i] = pos[i] + vel[i] * cfg.dt
}
```

## 6. Standard Library (`std/`)

Run `slime explain std.<module>` for exact signatures and details:
- `std.math`: pure `@no_alloc` GPU-compatible math (`lerp`, `clamp01`, `smoothstep`, `mat4_ortho`, PRNG).
- `std.io`: freestanding `@no_alloc` byte cursors, total comparisons, checked numeric parse/format into `[u8]`.
- `std.collections`: `RingQueue16`, `MinHeap16`, `insertion_sort_stable`, `Deque<T>` (with `try_push_*`).
- `std.audio`: `@no_alloc` `Oscillator`, `Adsr`, `OnePoleLowpass`, `soft_clip`.
- `std.color`: `Rgba`, `Hsva`, `premultiply`, `srgb_to_linear`, `palette_neon`.
- `std.csv` / `std.json` / `std.utf8`: strict bounded `@no_alloc` chunk-safe streaming parsers/codecs.
- `std.physics2d`: deterministic `table<Body2D>` integration & `for_each_pair_mut` collisions.
- `std.ui`: immediate-mode GPU UI emitting flat `table<UiQuad>` instances.

## 7. CLI Discovery & Workflows

Prefer deterministic offline CLI inspection before guessing:
- **Map a repo or package:** `slime map [--sig] [--path DIR] [glob] [--json]`
- **Explain an error or topic:** `slime explain <E0xxx|E_*|topic> [--json]` or `slime explain --list`
- **Check / format / test / run:**
  - `slime check <file|pkg> [--locked] [--offline] [--json]`
  - `slime fmt <file> [--check]`
  - `slime test <file|pkg> [--filter PAT] [--json]`
  - `slime run <file> [--fn F] [--arg T:V] [--backend vm|jit|native] [--json]`
- **Incremental & layout inspection:**
  - `slime query <file> <diagnostics|hover|definition|symbols|completions|references|stats> [--offset N]`
  - `slime query <file|pkg> explain-allocation [--fn NAME]`
  - `slime inspect layout <file|pkg> --type <NAME> [--target native|web] [--json]`
  - `slime inspect draw <file> [--json]`
- **Upgrade audit / contract diff:**
  - `slime upgrade-diff <path> [--baseline OLD.wasm] [--json]`
  - `slime upgrade-diff OLD NEW [--consumer DIR]... [--repin] [--json]`

## 8. Engine Cartridges & Byte Budgets

Export ABI-safe functions with `@export` (or `@export("c_name")`) and declare module budgets with `@!budget(...)`:

```slime
@!budget(binary_kb <= 512)

@export("cartridge_step")
@no_alloc
pub fn step_scalar(x: f32, vel: f32, dt: f32) -> f32 {
    x + vel * dt
}
```

Single-command multi-host packaging (`slime build <file|pkg> --lib --target <T> --release`):
- `web`: stripped `.wasm` + `.wasm.sym` + `.d.ts` + zero-dep `.mjs` loader (add `--simd128` or `--bundle-html`).
- `web-worklet`: zero-alloc `@no_alloc` `AudioWorkletProcessor` + `SharedArrayBuffer` SPSC ring (add `--simd128`).
- `clap`: single-file CLAP 1.2 DSP plugin bundle (`.clap`, verified `@no_alloc`, optional `slime.hotswap`).
- `c`: static `.a` + C11/C++17 `.h` header.
- `swift`: `.xcframework` + `module.modulemap` + safe `.swift` wrapper + `.msl`.
- `rust`: static `.a` + safe Rust crate (`#![forbid(unsafe_code)]` caller).
- `windows-x86_64-msvc`: COFF `.obj`/`.lib` + `.h` + `.hlsl`.

Byte-budget inspection & CI gates (strict decimal bytes; `1 MB = 1,000,000 B`):
- `slime build <pkg> --target web --release --locked --offline --opt size --budget-bytes 35000 --json`
- `slime size <bin> --ledger [--budget-bytes N] [--gzip-budget-bytes N]`
- `slime size <bin> --why --source <file> --target native|web [--json]` (target: `0 B` unassigned)
- `slime size <new> --diff <old>`
