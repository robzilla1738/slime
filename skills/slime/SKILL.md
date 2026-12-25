---
name: slime
description: Write, inspect, test, verify, debug, and package Slime (.slime) v0.4 code using compiler-verified syntax, print/println, generic trait methods, Law of Exclusivity, non-Copy Vec indexing, text-keyed Map/Set, first-class closures, columns<T>/table<T>, const generics, @linear handles, forall property tests, std.verify, @no_alloc, @gpu workgroup/exclusivity, and Engine Cartridge build targets.
---

# Slime Agent Guide (v0.4)

Slime is a zero-GC, lifetime-free, data-oriented systems language targeting native executables, freestanding WebAssembly (`wasm32`), Naga-compiled GPU shaders, real-time `@no_alloc` audio, and multi-host Engine Cartridges.

Every `slime` code block below is compiled, executed, or checked for its exact diagnostic code by `tools/check_docs_codeblocks.sh` in CI (zero `ignore` blocks).

## 1. Non-Negotiable Syntax Rules

- **No `::` separator:** use `.` for module paths, associated functions, and enum variants (`Option.None`, `columns.<Particle>.new()`). `::` fails with `E0008`.
- **Optional semicolons** at newlines. Keep binary operators at the end of the previous line; method chains may start with `.`.
- **34 keywords:** `assert break capability const continue else enum extern false fn for if impl in let loop match mod mut pub return self Self struct take test trait true type use uses where while with`.
- **No** `'a` lifetimes, `unsafe`, `null`, `nil`, `try`, `catch`, `throw`, `class`, `extends`, or `as`.
- **Numeric defaults & casts:** unsuffixed ints default to `i32` (`i8 i16 i32 i64 isize u8 u16 u32 u64 usize`); unsuffixed floats default to `f32` (`f32`/`f64`). No implicit widening/narrowing — use `.to_i32()`, `.to_u32()`, `.to_f32()`, `u8.try_from(x)`. IEEE-754 bitcasts use `.to_bits()`, `f32.from_bits(u32)`, and `f64.from_bits(u64)`.
- **Built-in console output:** `print(x)`, `println(x)`, and zero-arg `println()` support `str`, `String` (borrowed, non-consuming), `bool`, all signed/unsigned ints, `f32`, and `f64` (`E0302` otherwise; `E0309` on bad arity/labels). Rejected in `@no_alloc` (`E_ALLOC_IN_NO_ALLOC`) and `@gpu` (direct/transitive, including via methods, `E_GPU_EFFECT`). Zero runtime/import overhead when unused.
- **Standalone stdlib imports:** `use std.<mod>.*` / `use std.<mod>.{...}` resolves embedded `std/` modules across CLI, package, and `slime-wasm` builds (embedded `test` blocks are stripped). Unresolved `use` declarations emit `E0211`.
- **Checked arithmetic everywhere** (debug and release trap with `OVERFLOW = 1` / `DIV_ZERO = 2`). Use `.wrapping_add`, `.saturating_sub`, or `.checked_mul` explicitly.
- **Explicit generic calls** use `.<T>`: `columns.<Particle>.with_capacity(16u32)`.
- **Parameter passing modes:** `x: T` (read view), `mut x: T` (caller writes `f(mut x)` or `E0406`), `take x: T` (move ownership).
- **Explicit capabilities:** declare required host effects with `uses { Gpu, Clock, ... }` after the return type and bind providers statically with `with { Gpu.Null } { ... }`.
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
    if x < 0 { return Err(ParseErr.Negative) }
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

Choose **`columns<T>`** for handle-free dense SoA layout (particles, DSP voices, telemetry, filtering): parallel `[Field]` arrays + `len` + `capacity` with zero slot map, reverse index, free list, or generation checks. Access columns via `cols.project(field...)` or `columns<T, field>` parameters.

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

test "columns project, retain_mut, and explicit conversions" {
    let mut cols = columns.<Particle>.with_capacity(4u32)
    cols.push(Particle { pos: vec2(1.0, 2.0), vel: vec2(4.0, 6.0), life: 1.0 })
    cols.push(Particle { pos: vec2(0.0, 0.0), vel: vec2(1.0, 1.0), life: 0.0 })
    integrate(mut cols.project(pos), cols.project(vel), 0.5)
    cols.retain_mut(|mut p| p.life > 0.0)
    assert cols.len() == 1usize
    let pv = cols.project(pos)
    assert pv.pos[0u32].x == 3.0 && pv.pos[0u32].y == 5.0

    let tbl = cols.into_table()
    let cols2 = tbl.into_columns()
    assert cols2.len() == 1usize
}
```

Overlapping mutable projections fail with `E0404`, and reading an unprojected field fails with `E0306`:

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

## 4. Const Generics, Generic Traits, Non-`Copy` `Vec`, Text Maps & Closure Variables

- **Const integer generics:** parameterize structs/functions by `const N: usize` for fixed inline `[T; N]` buffers (literals or forwarded `const N`; no type-level arithmetic).
- **Generic trait method calls:** inside bounded functions, structs, or `impl` blocks (`fn f<T: Trait>(x: T)`, multi-bounds `T: A + B`, `where` clauses, supertraits), call instance methods `x.method(...)` (`self`, `mut self`, `take self`) and associated functions `T.assoc(...)` with `Self -> T` substitution across chained calls. Missing impls fail with `E0318` (naming the type and trait), ambiguous bounds with `E0317`, and missing methods with `E0310`.
- **Recursive heap containers:** cycles passing through heap indirection (`Vec<Node<T>>`, `table<Node<T>>`, `columns<Node<T>>`, `Map<K, Node<T>>`) have finite stride and emit full multi-level RAII drop glue. Direct recursive value cycles fail with `E0408`.
- **Non-`Copy` `Vec<T>` place indexing:** `v[i].field`, `v[i].field = ...`, `v[i].name.len()`, `println(v[i].name)`, borrowed calls (`greet(v[i])`), and `v[i].children.push(...)` work in place with deterministic `BOUNDS` traps. Whole-element moves (`let p = v[i]`, `take v[i]`), non-`Copy` field moves (`let s = v[i].name`), and `.get(i)` still fail with `E0401`; escaping views (`let s = v[i].name.as_str()`) fail with `E0409`. Use `v.retain_mut(...)`, `pop()`, `remove(i)`, or `swap_remove(i)` to filter or drain owned items.
- **Text-keyed `Map`/`Set`:** `Map<String, V>` (both `Copy` and non-`Copy` `V`), `Map<str, V>`, `Set<String>`, and `Set<str>` use deterministic UTF-8 byte hashing/equality with zero-alloc `str` lookups (`m.get("alice")`, `m.contains_key("alice")`, `m.remove("alice")`) and full RAII drop glue on overwrite/remove/clear/rehash/exit. `Map<String, NonCopy>.get(...)` fails with `E0401`.
- **First-class closure variables:** `let f = |x| ...; f(5)` works for non-capturing closures (usable as `fn(...)` values, aliases, args, and return values) and zero-alloc capturing closures (`Copy` snapshots, non-`Copy` borrows, exclusive `mut` borrows, nested closures, `retain_mut`/`sort_by`). NLL exclusivity rejects conflicting outer reads/writes while a `mut`-capturing closure variable stays live (`E0404`; overlapping live `mut` closures fail with `E_ALIAS_CONFLICT`), and outer locals remain usable after the closure's last use. Escaping captures fail with `E0409`.
- **Scoped mutable local captures:** non-escaping callbacks (`retain_mut`, `for_each_pair_mut`, `sort_by`) exclusively borrow outer `let mut` scalars and aggregates under the Law of Exclusivity. `sort_by` requires `Copy` elements (`E0401` otherwise).

```slime,run
@copy
struct Ring<T, const N: usize> {
    buf: [T; N],
    head: usize,
}

fn ring_push<const N: usize>(mut r: Ring<i32, N>, val: i32) {
    r.buf[r.head % N] = val
    r.head = r.head.wrapping_add(1usize)
}

struct Node<T> {
    label: String,
    val: T,
    children: Vec<Node<T>>,
}

test "const generics, recursive Vec, and scoped mut captures" {
    let mut ring = Ring { buf: [0; 4], head: 0usize }
    ring_push(mut ring, 11)
    ring_push(mut ring, 42)
    assert ring.buf[1usize] == 42

    let mut kids: Vec<Node<i32>> = Vec.new()
    kids.push(Node { label: String.from("keep"), val: 2, children: Vec.new() })
    kids.push(Node { label: String.from("drop"), val: 9, children: Vec.new() })
    let mut root = Node { label: String.from("root"), val: 1, children: kids }
    let mut visited = 0u32
    root.children.retain_mut(|mut ch| {
        visited += 1u32
        ch.val < 5
    })
    assert visited == 2u32 && root.children.len() == 1usize

    let mut arr = [9, 3, 7, 1]
    let mut comps = 0u32
    arr.sort_by(|a, b| {
        comps += 1u32
        a < b
    })
    assert arr[0usize] == 1 && arr[3usize] == 9 && comps > 0u32
}
```

Generic trait methods, `println`, non-`Copy` `Vec<T>` place indexing, text-keyed `Map<String, V>` with zero-alloc `str` lookup, and first-class closure variables:

```slime,run
trait Scored {
    fn score(self) -> i32
}

struct Person {
    name: String,
    age: i32,
}

impl Scored for Person {
    fn score(self) -> i32 { self.age + self.name.len().to_i32() }
}

fn measure<T: Scored>(item: T) -> i32 {
    item.score()
}

test "daily-driver print, traits, Vec place index, text Map, and closure vars" {
    let mut people: Vec<Person> = Vec.new()
    people.push(Person { name: String.from("alice"), age: 30 })
    people[0usize].age = 31
    println(people[0usize].name)

    let mut scores: Map<String, i32> = Map.new()
    scores.insert(String.from("alice"), measure(people[0usize]))

    let mut hits = 0
    let bump = |d: i32| { hits += d; hits }
    let a = bump(2)
    let b = bump(4)
    assert a == 2 && b == 6 && hits == 6

    let add_hits = |x: i32| x + hits
    let total = match scores.get("alice") {
        .Some(v) => add_hits(v),
        .None => 0,
    }
    assert total == 42 && people[0usize].age == 31
}
```

## 5. Opt-In `@linear` Must-Consume Handles

Annotate structs or enums with **`@linear`** when silent scope-exit drop is a bug (transactions, command encoders, stream commits). Every live `@linear` value must be explicitly consumed via a `take self` method or destructuring on **every** path — including early `?`, `return`, `break`, and overwrites (`E_LINEAR_UNCONSUMED`). `@linear` types cannot be marked `@copy` or copied implicitly (`E_LINEAR_COPY`).

```slime,run
@linear
struct Tx {
    id: i64,
    active: bool,
}

impl Tx {
    fn begin(id: i64) -> Tx {
        Tx { id, active: true }
    }

    fn commit(take self) -> Result<i64, i32> {
        let Tx { id, active } = self
        if active { Ok(id) } else { Err(-1) }
    }

    fn rollback(take self) -> i64 {
        let Tx { id, active: _ } = self
        id
    }
}

fn finish_tx(id: i64, ok: bool) -> Result<i64, i32> {
    let tx = Tx.begin(id)
    if ok {
        tx.commit()
    } else {
        let _ = tx.rollback()
        Err(-2)
    }
}

test "linear handle consumed on every branch" {
    match finish_tx(7, true) {
        Ok(id) => { assert id == 7i64 },
        Err(_) => { assert false },
    }
    match finish_tx(7, false) {
        Ok(_) => { assert false },
        Err(code) => { assert code == -2 },
    }
}
```

Dropping a `@linear` value on an early return fails at compile time with `E_LINEAR_UNCONSUMED`:

```slime,compile_fail(E_LINEAR_UNCONSUMED)
@linear
struct Tx {
    id: i64,
}

pub fn bad(abort: bool) -> i64 {
    let tx = Tx { id: 1i64 }
    if abort {
        return -1i64
    }
    let Tx { id } = tx
    id
}
```

## 6. Property Testing (`forall`), `keep --replay`, and `std.verify`

- **Seeded `forall` property tests** run inside `slime-vm` with MIR branch-edge coverage scheduling and automatic counterexample shrinking (< 500 ms), adding **zero bytes** to `--release`. Supported types (`E0332` otherwise): `bool`, integers, `f32`/`f64`, `String`, `Vec<T>`, `[T; N]`, and non-linear structs/enums.
- Run with `slime test <file|pkg> [--fuzz-cases N] [--seed S] [--json]` (default `64` cases).
- On failure, materialize the shrunk regression snippet: `slime keep --replay <slime-replay-v1:...> [--file PATH] [--name NAME] [--out OUT.slime | --stdout]`. It emits a bare `test "..." { ... }` block ready to append/paste into the target `.slime` module (not a standalone file).
- **`std.verify`** provides bounded finite-state model checking purely in `slime-vm`: `explore`, `explore_dfs`, `invariant`, `invariant_transition`, and `linearizable` (Wing-Gong up to 64 ops; check `LinearizeResult.truncated`).
  - `step: fn(u64, u32) -> Option<u64>` returns `Some(next_state)` if the action is enabled or `None` if disabled; `check`/`pred: fn(u64) -> bool`; `transition_ok: fn(u64, u32, u64) -> bool`; `ref_step: fn(u64, u32, i32) -> RefStep`.

```slime,run
test "wrapping addition commutes" (forall a: i32, b: i32) {
    assert a.wrapping_add(b) == b.wrapping_add(a)
}

test "xor is self-inverse" (forall x: u32, mask: u32) {
    assert ((x ^ mask) ^ mask) == x
}
```

`std.verify` API (`use std.verify.{...}` resolves automatically in standalone `slime` CLI, package builds, and `slime-wasm`/Playground VFS with embedded `test` blocks stripped; unknown imports fail with `E0211`):

```text
use std.verify.{
    SearchStatus, ExploreConfig, ExploreResult,
    HistoryOp, RefStep, LinearizeResult,
    explore, explore_dfs, invariant, invariant_transition, linearizable,
}

fn step_counter(s: u64, action: u32) -> Option<u64> {
    if action == 0u32 { Some(s + 1u64) } else { None }
}
fn within_limit(s: u64) -> bool { s <= 8u64 }

let cfg = ExploreConfig { action_count: 1u32, max_depth: 8u32, max_states: 64u32 }
let ok = invariant(0u64, cfg, step_counter, within_limit)       // status == SearchStatus.Exhausted
let bad = explore(0u64, cfg, step_counter, below_two)           // status == SearchStatus.Violation
let lin = linearizable(0u64, ops, 1024u32, ref_step)            // check lin.truncated before trusting false
```

## 7. Transitive `@no_alloc`

`@no_alloc` proves zero heap allocations across the entire transitive call graph.
- Allowed: `try_push`, `try_insert`, `retain_mut`, `pair_mut`, `for_each_pair_mut`, fixed arrays, stack values.
- Rejected: `print`/`println`, `new`, `with_capacity`, `reserve`, `push`, `insert`, `into_table`, growing `Vec`/`String`/`Map` (`E_ALLOC_IN_NO_ALLOC`), and unverified indirect calls (`E_INDIRECT_IN_NO_ALLOC`).
- Trace the shortest allocation chain with `slime query <file> explain-allocation --fn <NAME>`.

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

## 8. Unified CPU + GPU Shaders (`@gpu`, `@workgroup_var`, Exclusivity & Oracle)

`@gpu(vertex|fragment|compute)` functions are pure, `@no_alloc`, non-recursive (`E_GPU_RECURSION`), with empty `uses { }` (`E_GPU_EFFECT`) and no `print`/`println` (direct or transitive, including via method calls, `E_GPU_EFFECT`). Naga lowers them to WGSL, SPIR-V, MSL, and HLSL.
- Legal types: `bool`, `i32`, `u32`, `f32`, `vec2/3/4*`, `mat2/3/4`, `[T; N]`, legal `@copy` structs, `@storage(read|read_write)` slices or `gpu_buf<T>`/`gpu_columns<T>`, and `@binding(group, slot)` textures/samplers.
- `@uniform` uses `std140`; `@storage` uses `std430`. Inspect with `slime inspect layout <file> --type <T>` and `slime inspect draw <file>`.
- **Workgroup memory & barriers:** declare `@workgroup_var var tile: [T; N]` and call `Gpu.workgroup_barrier()`. Barriers inside divergent control flow fail with `E_GPU_DIVERGENT_BARRIER`.
- **GPU buffer exclusivity:** passing overlapping `gpu_buf<T>` or `gpu_columns<T>` bindings to a dispatch with `@storage(read_write)` fails with `E_GPU_BINDING_ALIAS`.
- **VM shader oracle:** run `@gpu` entry points in `slime-vm` with `slime test <file|pkg> --gpu-oracle [--json]`.

```slime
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
struct Camera {
    view_proj: mat4,
    time: f32,
}

@gpu(vertex)
fn particle_vert(p: Particle, @uniform cam: Camera, @builtin(vertex_index) vi: u32) -> ParticleVarying {
    let corners = [vec2(-1.0, -1.0), vec2(1.0, -1.0), vec2(-1.0, 1.0), vec2(1.0, 1.0)]
    let uv = corners[vi % 4u32]
    ParticleVarying {
        clip_pos: cam.view_proj * vec4(p.pos + uv * 4.0, 0.0, 1.0),
        uv,
        color: vec4(p.color.rgb, clamp(p.color.a * clamp(p.life, 0.0, 1.0), 0.0, 1.0)),
    }
}

@gpu(fragment)
fn particle_frag(input: ParticleVarying) -> @location(0) vec4 {
    vec4(input.color.rgb, input.color.a * clamp(1.0 - input.uv.len_sq(), 0.0, 1.0))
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
```

Divergent barriers and aliased mutable GPU storage bindings are rejected statically:

```slime,compile_fail(E_GPU_DIVERGENT_BARRIER)
@gpu(compute)
@workgroup_size(64)
fn bad_barrier(
    @builtin(local_invocation_id) lid: vec3u,
    @storage(read_write) out: gpu_buf<f32>,
) {
    @workgroup_var var tile: [f32; 64]
    let li = lid.x
    if li < 32u32 {
        tile[li] = 1.0f32
        Gpu.workgroup_barrier()
    }
    out[li] = tile[li]
}
```

```slime,compile_fail(E_GPU_BINDING_ALIAS)
@gpu(compute)
@workgroup_size(64)
fn copy_buf(
    @builtin(global_invocation_id) gid: vec3u,
    @storage(read) src: gpu_buf<f32>,
    @storage(read_write) dst: gpu_buf<f32>,
) {
    let i = gid.x
    dst[i] = src[i]
}

fn bad_dispatch(buf: gpu_buf<f32>) uses { Gpu } {
    Gpu.dispatch(copy_buf, [1u32, 1u32, 1u32], buf, buf)
}
```

## 9. Standard Library (`std/`)

Run `slime explain std.<module>` for exact signatures; import with `use std.<module>.*` or `use std.<module>.{...}` (embedded `test` blocks are stripped; unknown imports emit `E0211`):
- `std.math`: pure `@no_alloc` GPU-compatible math (`lerp`, `clamp01`, `smoothstep`, `mat4_ortho`, PRNG).
- `std.io`: freestanding `@no_alloc` byte cursors, total comparisons, checked parse/format into `[u8]`.
- `std.collections`: `RingQueue16`, `MinHeap16`, `insertion_sort_stable`, `Deque<T>` (`try_push_*`).
- `std.audio`: `@no_alloc` `Oscillator`, `Adsr`, `OnePoleLowpass`, `soft_clip`.
- `std.color`: `Rgba`, `Hsva`, `premultiply`, `srgb_to_linear`, `palette_neon`.
- `std.csv` / `std.json` / `std.utf8`: strict bounded `@no_alloc` streaming parsers/codecs.
- `std.physics2d`: deterministic `table<Body2D>` integration & `for_each_pair_mut` collisions.
- `std.ui`: immediate-mode GPU UI emitting flat `table<UiQuad>` instances.
- `std.verify`: bounded VM model checker (`explore`, `explore_dfs`, `invariant`, `invariant_transition`, `linearizable`).

## 10. CLI Discovery, Codegen Inspection & Verified JIT

- **Map / explain:**
  - `slime map [--sig] [--path DIR] [glob] [--json]`
  - `slime explain <E0xxx|E_*|topic> [--json]` or `slime explain --list`
  - `slime explain codegen <file|pkg> --fn <NAME> [--target native|web|gpu] [--opt speed|size|none] [--target-cpu generic|x86-64-v3|apple-m1|native] [--simd128|--no-simd128] [--json]`
- **Check / format / test / run:**
  - `slime check <file|pkg> [--locked] [--offline] [--json]`
  - `slime fmt <file> [--check]`
  - `slime test <file|pkg> [--filter PAT] [--backend vm|jit] [--jit-verify] [--gpu-oracle] [--fuzz-cases N] [--seed S] [--locked] [--offline] [--json]`
  - `slime run <file> [--fn F] [--arg T:V] [--backend vm|jit|native] [--jit-verify] [--json]`
  - `slime keep --replay <token> [--file PATH] [--name NAME] [--out OUT.slime | --stdout]`
- **Incremental, layout & upgrade inspection:**
  - `slime query <file> <diagnostics|hover|definition|symbols|completions|references|stats> [--offset N]`
  - `slime query <file|pkg> explain-allocation [--fn NAME]`
  - `slime inspect layout <file|pkg> --type <NAME> [--target native|web] [--json]`
  - `slime inspect draw <file> [--json]`
  - `slime upgrade-diff <path> [--baseline OLD.wasm] [--json]` / `slime upgrade-diff OLD NEW [--consumer DIR]... [--repin] [--json]`

## 11. Engine Cartridges, Target Tuning & Byte Budgets

Export ABI-safe functions with `@export` (or `@export("c_name")`) and declare module budgets with `@!budget(...)`:

```slime
@!budget(binary_kb <= 512)

@export("cartridge_step")
@no_alloc
pub fn step_scalar(x: f32, vel: f32, dt: f32) -> f32 {
    x + vel * dt
}
```

Single-command packaging (`slime build <file|pkg> --lib --target <T> --release`):
- `web`: stripped `.wasm` + `.wasm.sym` + `.d.ts` + zero-dep `.mjs` loader (`--simd128|--no-simd128`, `--bundle-html`).
- `web-worklet`: zero-alloc `@no_alloc` `AudioWorkletProcessor` + `SharedArrayBuffer` SPSC ring (`--simd128|--no-simd128`).
- `clap`: single-file CLAP 1.2 DSP plugin bundle (`.clap`, verified `@no_alloc`, optional `slime.hotswap`).
- `c`: static `.a` + C11/C++17 `.h` header.
- `swift`: `.xcframework` + `module.modulemap` + safe `.swift` wrapper + `.msl`.
- `rust`: static `.a` + safe Rust crate (`#![forbid(unsafe_code)]` caller).
- `windows-x86_64-msvc`: COFF `.obj`/`.lib` + `.h` + `.hlsl`.

Native CPU tuning & byte budgets (strict decimal bytes; `1 MB = 1,000,000 B`):
- `slime build <pkg> --target native --release --target-cpu <generic|x86-64-v3|apple-m1|native>`
- `slime build <pkg> --target web --release --locked --offline --opt size --simd128 --budget-bytes 35000 --json`
- `slime size <bin> --ledger [--budget-bytes N] [--gzip-budget-bytes N]`
- `slime size <bin> --why --source <file> --target native|web [--json]` (target: `0 B` unassigned; standalone `.wasm`/`.o`/`.a` artifacts carry no build-profile tag, so `profile` is `"unknown"` without debug sections)
- `slime size <new> --diff <old>`
