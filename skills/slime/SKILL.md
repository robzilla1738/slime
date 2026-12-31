---
name: slime
description: Write, inspect, fix, test, verify, and package Slime (.slime) v0.5 code using compiler-verified syntax, uses/with effects, view/mut/from loans, @linear handles, columns<T>/table<T>, @no_alloc, @gpu, forall, std.verify, slime fix/context/guide/mcp, and Cartridge targets.
---

# Slime Agent Guide (v0.5)

Slime targets native, freestanding `wasm32`, GPU shaders, real-time `@no_alloc` audio and Engine Cartridges without GC or lifetime annotations.

`tools/check_docs_codeblocks.sh` checks examples and error codes.

## 1. Core Syntax & Edition 0.5 Rules

- **No `::` separator:** use `.` for module paths, associated functions, and user-defined enum variants (`ParseErr.Negative`, `columns.<Particle>.new()`). `::` is `E0008`. Built-in `Option`/`Result` constructors use bare `Some(v)`, `None`, `Ok(v)`, `Err(e)` (or `.Some(v)` / `.None` in `match` arms), **not** `Option.None` (`E0323`/`E0320`).
- **Optional semicolons** at newlines. Keep binary operators at end of previous line; method chains may start with `.`. Comparison operators (`<`, `<=`, `>`, `>=`, `==`, `!=`) cannot be chained without parentheses or `&&` (`E0108`).
<!-- BEGIN GENERATED: skill_keywords -->
- **Keywords (36):** `Self assert break capability const continue defer else enum errdefer extern false fn for if impl in let loop match mod mut pub return self struct take test trait true type use uses where while with`.
<!-- END GENERATED: skill_keywords -->
- **Absent by design:** no `'a` lifetimes, `unsafe`, `null`, `nil`, `try`, `catch`, `throw`, `class`, `extends`, or `as`.
- **Value structs/enums & equality:** add `@copy` on small structs/enums that are copied by value or compared with `==`.
- **Numerics & casts:** unsuffixed ints default to `i32` (`i8..i64`, `isize`, `u8..u64`, `usize`); floats default to `f32` (`f32`/`f64`). No implicit casts — use `.to_i32()`, `.to_i64()`, `.to_u32()`, `.to_usize()`, `.to_f32()`, `u8.try_from(x)`, `.to_bits()`, `f32.from_bits(u32)`. Array indices and range bounds use `usize` (`0usize..len`, `xs[0usize]`); bit-shift counts use `u32`.
- **Checked arithmetic everywhere** (debug and release trap on `OVERFLOW=1` / `DIV_ZERO=2`). Use `.wrapping_add`, `.saturating_sub`, `.checked_mul` explicitly.
- **Generic calls** use `.<T>`: `columns.<Particle>.with_capacity(16u32)`.
- **Parameter modes:** `x: T` (read view), `mut x: T` (caller writes `f(mut x)` or `E0406`), `take x: T` (move).
- **Returned views & zero-copy (`T05`/`T07`):** `view T`/`mut T` (auto-tied or `from a, b`), `view struct Name { ... }` (`mut` views rejected `E0405`), `Vec<Token> from src`, `StrSpan`/`ByteSpan` (8 B), `StrSpan64` (16 B), `span_of`/`slice`, and `Owned.parse(take raw, |src| ...)` (no view-bearing `Err` or unverified captures, `E0409`).
- **Edition 0.5 text & interpolation (`T08`):** under `edition = "0.5"`, `"{x:.1}"`/`:x`/`:X`/`:b` (`{{`/`}}` escapes) evaluates to owned `String` (`E0301` if assigned to `str`); v0.4 bare `{ident}` warns `W0101` (`slime fix <path> --edition 0.5`). `@no_alloc` `fmt_into(mut buf: [u8], fmt) -> Result<str, FmtError>` ties `Ok(str)` loan to `buf`. `print`/`println` format any value universally; `dbg(expr)` is dev-only (`E_RELEASE_DEV_CAP` in `--release`). UTF-8 `str`/`String` methods: `starts_with`, `ends_with`, `contains`, `find`, `split`, `split_once`, `lines`, `trim*`, `replace`, `chars`, `bytes`, `to_string`, `parse.<T>()`, `str == String`.
- **Effects**. Declare `uses { Fs }` for rooted `Fs.read_bytes`, `write_atomic`, `exists`, `mkdir_p` or `uses { Stdio }` for `Stdio.read_bytes(n)`, `write_bytes`, `flush`. Handle `IoError`. Tests get `Console`. Use `Clock.Fixed` for deterministic deltas.
- **Single error channel:** `Result<T, E>`, `Option<T>`, postfix `?` (`E0313` on mismatch). `match` must be exhaustive (`E0312`).
- **Refinements:** put `where` before `= default` (`gain: f32 where self >= 0.0 = 1.0`). Non-bool predicate is `E0501`.

```slime,run
@copy
struct Sample {
    value: i32,
    gain: f32 where self >= 0.0 = 1.0,
}

enum ParseErr { Negative }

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
- Allowed: disjoint struct fields (`step(mut w.a, mut w.b)`), disjoint `columns<T>.project(...)`, distinct literal indices (`a[0]`, `a[2]`), `pair_mut` / `for_each_pair_mut`.
- Rejected: aliased root (`E0404`), overlapping mutable `columns<T>` projections (`E0404`), structural mutation inside `for ... in` (`E0403`), overlapping range loans (`E_ALIAS_CONFLICT`).

```slime,compile_fail(E0404)
fn swap_i32(mut a: i32, mut b: i32) {
    let tmp = a; a = b; b = tmp
}

pub fn bad() -> i32 {
    let mut x = 10
    swap_i32(mut x, mut x)
    x
}
```

## 3. `columns<T>` vs `table<T>`

- **`columns<T>`:** handle-free dense SoA (parallel `[Field]` arrays + `len` + `capacity`, zero slot map/free list/generation checks). Project with `cols.project(field...)` or `columns<T, field>`.
- **`table<T>`:** generational `Id<T>` handles (`insert`/`try_insert`, `get`, `with_mut`, `remove`, `swap_remove`, `pair_mut`, `for_each_pair_mut`).
- Convert explicitly with `t.into_columns()` and `c.into_table()` (move-checked `E0407`).

```slime,run
@copy
struct Particle { pos: vec2, vel: vec2, life: f32 }

fn integrate(mut pv: columns<Particle, pos>, vv: columns<Particle, vel>, dt: f32) {
    for i in 0usize..pv.len() {
        pv.pos[i] = pv.pos[i] + vv.vel[i] * dt
    }
}

test "columns project, retain_mut, and conversion" {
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

```slime,compile_fail(E0404)
@copy
struct Particle { pos: vec2, vel: vec2, life: f32 }
fn pair(mut a: columns<Particle, pos, vel>, mut b: columns<Particle, vel, life>) {}
pub fn bad() {
    let mut cols = columns.<Particle>.new()
    pair(mut cols.project(pos, vel), mut cols.project(vel, life))
}
```

```slime,run
@copy
struct Unit { x: f32, hp: i32 }

test "table handles and pair_mut" {
    let mut units = table.<Unit>.with_capacity(4u32)
    let id_a = match units.try_insert(Unit { x: 1.0, hp: 10 }) { Ok(id) => id, Err(_) => { assert false; return } }
    let _id_b = match units.try_insert(Unit { x: 2.0, hp: 10 }) { Ok(id) => id, Err(_) => { assert false; return } }
    units.for_each_pair_mut(|mut a, mut b| {
        a.hp = a.hp.saturating_sub(1)
        b.hp = b.hp.saturating_sub(1)
    })
    match units.get(id_a) { Some(u) => { assert u.hp == 9 }, None => { assert false } }
}
```

## 4. Generics, `comptime`, `dyn Trait`, `Shared<T>`, Containers & Closures

- **Const generics & `comptime` (`T09`):** `[T; N + 1]` / `[T; N * 2]` (`E0320` overflow/div0); `comptime for f in T.fields` (`f.name`, `f.ty`, `f.attrs`, `f.has_attr("...")`, `val.(f)`, `mut val.(f)`) and `T.variants` (`1024`/loop fuel).
- **Dynamic dispatch & `Shared<T>` (`T10`):** borrowed `dyn Trait` (non-`Copy` view, no `Vec<dyn Trait>`), owned `Box<dyn Trait>`, acyclic `Shared<T>` (`Shared.new(take v)`, `.clone()`, `.get()`, rejects interior mutability/`FnOnce`/`dyn Trait` `E0330`), stored `Fn`/`FnMut`/`FnOnce` closures, operator traits (`Add`/`Sub`/`Mul`/`Div`/`Neg`/`Index`), `From` on `?`, fused `iter().filter().map().fold()` loops, struct update `User { age: 32, ..prev }`. `@no_alloc` (`E0331`) / `@gpu` (`E0510`) reject `Shared`/`Box<dyn>`/stored closures.
- **Containers:** `Vec<Node<T>>` / `table<Node<T>>` / `columns<Node<T>>` / `Map<K, Node<T>>` (`E0408` value cycle); `v[i].field` in-place indexing; `Map<K, V>`/`.entry()`/`map[k]`/`Option<view V>`/zero-alloc `str` lookup; `let f = |x| ...` capturing closures (`E0409` on escape).
- **Concurrency, FFI, secrets, persistence & assets (`T11`–`T14`, `T20`–`T21`):** private helpers infer `uses`, `pub fn` requires explicit `uses` (`E0315` autofix), `with { Cap: [dyn] provider }`; contextual `tasks { spawn { ... } }` (borrows outer `str`/`[T]`/`Shared<T>`/`Atomic*`/`Chan<T>`, LIFO `@on_cancel`), `par for` (`Range`/`[T]`/`Vec<T>`/`[T; N]`), `Chan<T>`, `Lock<T>` (`.with(|mut x| ...)`), `AtomicU64`/`AtomicBool`; `Secret<T>` (`.expose_secret()`, rejected in output/interpolation `E0332`); `extern "c" fn` + `Ptr<T>`/`MutPtr<T>` gated to `trusted = true` (`E0221`); `stored table<T>`/`stored Map<K, V>`, `sql_check.<T>("...")` (`E0334`), `embed("shader.spv")` reads package-relative raw `[u8]` at compile time, including NUL and non-UTF-8 bytes (`E0333` for bad paths).

```slime,run
@copy
struct Ring<T, const N: usize> { buf: [T; N], head: usize }

fn ring_push<const N: usize>(mut r: Ring<i32, N>, val: i32) {
    r.buf[r.head % N] = val
    r.head = r.head.wrapping_add(1usize)
}

trait Scored { fn score(self) -> i32 }
struct Person { name: String, age: i32 }
impl Scored for Person { fn score(self) -> i32 { self.age + self.name.len().to_i32() } }
fn measure<T: Scored>(item: T) -> i32 { item.score() }

test "const generics, traits, Vec place index, text Map, closures" {
    let mut ring = Ring { buf: [0; 4], head: 0usize }
    ring_push(mut ring, 11)
    ring_push(mut ring, 42)
    assert ring.buf[1usize] == 42

    let mut people: Vec<Person> = Vec.new()
    people.push(Person { name: String.from("alice"), age: 30 })
    people[0usize].age = 31
    println(people[0usize].name)

    let mut scores: Map<String, i32> = Map.new()
    scores.insert(String.from("alice"), measure(people[0usize]))

    let mut hits = 0
    let bump = |d: i32| { hits += d; hits }
    assert bump(2) == 2 && bump(4) == 6 && hits == 6
    let add_hits = |x: i32| x + hits
    let total = match scores.get("alice") { .Some(v) => add_hits(v), .None => 0 }
    assert total == 42
}
```

## 5. `@linear` Must-Consume Handles

Annotate resources (transactions, encoders, commits) with `@linear`. Every live value must be consumed via `take self` or destructuring on **every** exit path (`E_LINEAR_UNCONSUMED`). Cannot combine with `@copy` (`E_LINEAR_COPY`).

```slime,run
@linear
struct Tx { id: i64, active: bool }

impl Tx {
    fn begin(id: i64) -> Tx { Tx { id, active: true } }
    fn commit(take self) -> Result<i64, i32> {
        let Tx { id, active } = self
        if active { Ok(id) } else { Err(-1) }
    }
    fn rollback(take self) -> i64 { let Tx { id, active: _ } = self; id }
}

fn finish_tx(id: i64, ok: bool) -> Result<i64, i32> {
    let tx = Tx.begin(id)
    if ok { tx.commit() } else { let _ = tx.rollback(); Err(-2) }
}

test "linear handle consumed on every branch" {
    match finish_tx(7, true) { Ok(id) => { assert id == 7i64 }, Err(_) => { assert false } }
    match finish_tx(7, false) { Ok(_) => { assert false }, Err(c) => { assert c == -2 } }
}
```

```slime,compile_fail(E_LINEAR_UNCONSUMED)
@linear
struct Tx { id: i64 }
pub fn bad(abort: bool) -> i64 {
    let tx = Tx { id: 1i64 }
    if abort { return -1i64 }
    let Tx { id } = tx
    id
}
```

## 6. Property Testing (`forall`) & `std.verify`

- Seeded `forall` property tests run in `slime-vm` with shrinking (0 bytes in `--release`). Supported (`E0332` otherwise): `bool`, ints, floats, `String`, `Vec<T>`, `[T; N]`, non-linear structs/enums.
- Materialize failures with `slime keep --replay <token> [--file PATH] [--name NAME] [--out OUT.slime | --stdout]`.
- `use std.verify.{...}` provides bounded VM model checking: `explore`, `explore_dfs`, `invariant`, `invariant_transition`, `linearizable` (up to 64 ops; check `truncated`).

```slime,run
test "wrapping addition commutes" (forall a: i32, b: i32) {
    assert a.wrapping_add(b) == b.wrapping_add(a)
}
```

## 7. Transitive `@no_alloc`

`@no_alloc` statically proves zero heap allocations transitively (`try_push`, `try_insert`, `retain_mut`, `pair_mut`, `for_each_pair_mut` allowed; `print`/`println`, `push`, `insert`, `new`, `reserve`, `into_table` rejected with `E_ALLOC_IN_NO_ALLOC`; indirect calls rejected with `E_INDIRECT_IN_NO_ALLOC`). Trace with `slime query <file> explain-allocation --fn <NAME>`.

```slime,compile_fail(E_ALLOC_IN_NO_ALLOC)
@copy
struct Sample { x: f32 }
@no_alloc
pub fn bad(mut cols: columns<Sample>) { cols.push(Sample { x: 1.0 }) }
```

## 8. Unified CPU + GPU Shaders (`@gpu`)

`@gpu(vertex|fragment|compute)` functions are pure, `@no_alloc`, non-recursive (`E_GPU_RECURSION`), with empty `uses { }` and no `print`/`println` (`E_GPU_EFFECT`). Naga emits WGSL, SPIR-V, MSL, and HLSL.
- Legal types: `bool`, `i32`, `u32`, `f32`, `vec2/3/4*`, `mat2/3/4`, `[T; N]`, legal `@copy` structs, `@storage(read|read_write)` slices or `gpu_buf<T>`/`gpu_columns<T>`, `@binding(group, slot)` textures/samplers.
- `@uniform` uses `std140`; `@storage` uses `std430`.
- `@workgroup_var var tile: [T; N]` + `Gpu.workgroup_barrier()` (divergent barrier -> `E_GPU_DIVERGENT_BARRIER`). Overlapping mutable storage bindings -> `E_GPU_BINDING_ALIAS`.
- Run shaders on CPU with `slime test <file|pkg> --gpu-oracle`.

```slime
@copy
struct Particle { pos: vec2, vel: vec2, life: f32 where self >= 0.0, color: vec4 }

@copy
struct ParticleVarying { @builtin(position) clip_pos: vec4, @location(0) uv: vec2, @location(1) color: vec4 }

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

```slime,compile_fail(E_GPU_DIVERGENT_BARRIER)
@gpu(compute) @workgroup_size(64)
fn bad_barrier(@builtin(local_invocation_id) lid: vec3u, @storage(read_write) out: gpu_buf<f32>) {
    @workgroup_var var tile: [f32; 64]
    let li = lid.x
    if li < 32u32 { tile[li] = 1.0f32; Gpu.workgroup_barrier() }
    out[li] = tile[li]
}
```

```slime,compile_fail(E_GPU_BINDING_ALIAS)
@gpu(compute) @workgroup_size(64)
fn copy_buf(@builtin(global_invocation_id) gid: vec3u, @storage(read) src: gpu_buf<f32>, @storage(read_write) dst: gpu_buf<f32>) {
    let i = gid.x; dst[i] = src[i]
}
fn bad_dispatch(buf: gpu_buf<f32>) uses { Gpu } { Gpu.dispatch(copy_buf, [1u32, 1u32, 1u32], buf, buf) }
```

For pointwise maps use `@cpu_gpu` on a pure function returning one value per record. Mark broadcasts `@uniform`. See `examples/07_cpu_gpu.slime`. Build with `--lib --target web --release --emit-compute`. Load the generated compute module with `loadCompute("advance",{backend:"auto"})`. Inspect the backend and fallbackReason. Use disjoint buffers for runInto, or bindGPU for resident GPU data. Check both backends on a non-multiple of the workgroup width.

<!-- BEGIN GENERATED: skill_stdlib_heading -->
## 9. Standard Library (`std/`, 56 Embedded Modules)
<!-- END GENERATED: skill_stdlib_heading -->

<!-- BEGIN GENERATED: skill_stdlib_list -->
Import with `use std.<module>.*` or `use std.<module>.{...}`:
`math`, `color`, `ui`, `audio`, `physics2d`, `utf8`, `io`, `json`, `csv`, `collections`, `verify`, `sim`, `http`, `ws`, `rpc`, `store`, `sql`, `render`, `assets`, `wire`, `cli`, `serde`, `option`, `result`, `vec`, `str`, `iter`, `map`, `set`, `rand`, `a11y`, `graph`, `hash`, `ordered_map`, `smallvec`, `bitset`, `slotmap`, `ring`, `interner`, `path`, `time`, `term`, `compress`, `stream`, `io_stream`, `toml`, `yaml`, `xml`, `msgpack`, `protobuf`, `tar`, `zip`, `arrow`, `parquet`, `simd`, `grad`.
<!-- END GENERATED: skill_stdlib_list -->

## 10. Agent Kit & CLI Workflow

- **Understand & navigate:**
  - `slime map [--sig] [--path DIR] [glob] [--json]`
  - `slime context <symbol|file:line> [--tokens N] [--path DIR|FILE] [--json]` (2000 tokens for definition, diagnostics/fixes, types, callers, callees and snippet). CLI/MCP `diagnostic_sites` links calls to causes by zero-based diagnostic index.
  - `slime guide [--section TOPIC] [--list] [--json]` (embedded guide)
  - `slime explain <E0xxx|E_*|topic|--list> [--json]` (failing and fixed examples)
  - `slime explain codegen <file|pkg> --fn NAME [--target native|web|gpu] [--json]`
- **Check, autofix, format, test & run:**
  - `slime check <file|pkg> [--locked] [--offline] [--watch] [--json]`
  - `slime fix <file|pkg> [--plan] [--edition 0.5] [--json]` (verified non-overlapping `Safe` fixes; never breaks compiling code)
  - `slime fmt <file|dir|slime.toml> [--check] [--json]` (idempotent formatting)
  - `slime test <file|pkg> [--filter PAT] [--backend vm|jit] [--jit-verify] [--gpu-oracle] [--fuzz-cases N] [--seed S] [--json]` (`--jit-verify` requires `--backend jit`; standalone files cannot `use` another `.slime` file without `slime.toml` + `mod`, so put inline `test` blocks in the file or a temp copy)
  - `slime run <file> [--fn F] [--arg T:V] [--backend vm|jit|native] [--jit-verify] [--json]` (`--jit-verify` requires `--backend jit`)
- **MCP server (stdio JSON-RPC 2.0, NDJSON or Content-Length):**
<!-- BEGIN GENERATED: skill_mcp_tools -->
  - `slime mcp` (16 tools) — `slime_check`, `slime_fix`, `slime_context`, `slime_explain`, `slime_guide`, `slime_fmt`, `slime_query`, `slime_inspect_case`, `slime_rewind`, `slime_prove`, `slime_test_plan`, `slime_keep`, `slime_gpu_cost`, `slime_diff`, `slime_ci_plan`, `slime_audit`.
<!-- END GENERATED: skill_mcp_tools -->
- **v0.5 time-travel, GPU cost, FFI & package trust:**
  - `slime open|query|dap|prove|keep <file.slimerun>` (3-tier recording: `--save-run [PATH]` / `--no-record` on `run`/`test`; `--record` opt-in on `build --release`)
  - `slime gpu cost <file|pkg> [--json]`, `slime bind <header.h> --out DIR [--json]`, `slime audit [<file|pkg>] [--json]`
  - `slime add <source> [--path DIR] [--rev REV|--registry DIR] [--pubkey HEX] [--cap C]... [--allow-trusted] [--json]`, `slime publish [<pkg>] --dry-run [--baseline OLD] [--json]`
- **Inspect & upgrade:**
  - `slime query <file> <diagnostics|hover|definition|symbols|completions|references|stats> [--offset N]`
  - `slime query <file|pkg> explain-allocation [--fn NAME]`
  - `slime inspect layout <file|pkg> --type NAME [--target native|web] [--json]` / `slime inspect draw <file> [--json]`
  - `slime upgrade-diff <path> [--baseline OLD.wasm] [--json]`

### Development workflow (watch, plan, diff, prove, replay)

- `slime check PATH --watch --json` watches files. Add `--stdin` (requires both flags) for manual checks. Read generation 1. After closing each batch of edits, send `check` + LF or CRLF. Read one JSON `check` or `error` even if unchanged. EOF exits cleanly. Invalid or unterminated commands fail.
- `slime test PATH --plan --json` runs tests and predicts reuse. Inspect dependencies, reason and blocker. `--reuse` accepts verified VM passes. Failures rerun. Absence proves nothing. Verify with `--fresh --all`.
- `slime diff BASE NEW --case FILE --json` compares ordered VM observations. Exit 1 needs review. Exit 4 lacks coverage. Read first_review even if final states match. `--reduce smaller.case` preserves its exact watched values. If baseline is correct, rerun that case with `--keep-baseline guard.slime` to check an integer or boolean test on both revisions. Append it to the entry module and rerun. Both retain exit 1 for reproduced differences.
- For scalar traps, give `slime prove RUN --original OLD --source FIX --expect T:V --json` an independent expectation. Reuse the inputs with `slime keep --out FILE`. A changed return alone cannot prove a fix.
- For clock-only VM traps, add `--record-clock` to `run`. Keep the generated `uses { Clock } replay "..."` fixture intact. Child task IDs require VM replay.
- Use the same `--sims N` on scalar `prove`, `keep` and `test FILE --filter NAME` to check N additional serial VM sibling orders. Inspect `sim_runs_passed` and `sim_last_choices`. Exhaustion is inconclusive. Plain tests do not explore orders. No mid-task preemption.
- `slime ci --plan --base REV --json` is advisory. Run the actual checks.

## 11. Engine Cartridges & Byte Budgets

Export ABI-safe functions with `@export` (or `@export("c_name")`) and declare budgets with `@!budget(...)`:

```slime
@!budget(binary_kb <= 512)
@export("cartridge_step")
@no_alloc
pub fn step_scalar(x: f32, vel: f32, dt: f32) -> f32 { x + vel * dt }
```

Targets for `slime build <file|pkg> --lib --target <T> --release`:
`web` (`.wasm` + `.wasm.sym` + `.d.ts` + `.mjs`, `--simd128`, `--bundle-html`), `web-worklet` (`AudioWorkletProcessor`), `clap` (CLAP 1.2 DSP plugin), `c` (`.a` + `.h`), `swift` (`.xcframework`), `rust` (safe crate), `windows-x86_64-msvc` (COFF + `.hlsl`).
Size budgets use strict decimal bytes: `slime size <bin> --ledger [--budget-bytes N] [--gzip-budget-bytes N]`, `--why --source <file> --target native|web`, `--diff <old>`.
