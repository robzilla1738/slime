# Slime specification — 05 · Interop, budgets and live development

For v0.3, see [v0.2 compatibility & migration](../v0.3-compat.md), [native C views](../v0.3-native-slice-abi.md), [generic ABI restrictions](../v0.3-generics.md), [WebAssembly allocation](../v0.3-wasm-memory.md) and the [release size ledger](../v0.3-release-size.md).

Slime is built to ship real, tiny binaries directly to end users **and** drop cleanly into existing TypeScript/Web, Rust, C/C++, or game-engine codebases with zero friction.

---

## 1. Size Targets & Sub-Megabyte Guarantees

| Artifact Class | Decimal Target | Notes |
| :--- | :--- | :--- |
| Stripped WASM compute kernel | **< 15,000 B** raw | Freestanding `wasm32-unknown-unknown`, zero libc |
| Drop-in TypeScript + WASM library | **< 50,000 B** gzipped | `.wasm` + generated `.d.ts` + zero-dependency loader |
| Standalone native or WebGPU/WASM app | **< 1,000,000 B** raw | Complete executable/HTML excluding user-supplied media assets *(strictly decimal, distinct from 1,024 KiB = 1,048,576 B)* |

How Slime enforces these sizes structurally:
1. **Whole-program MIR reachability shaking:** Unreachable functions, unused capabilities, unused stdlib routines, and unused history/replay code are dropped before LLVM codegen.
2. **Freestanding `wasm32-unknown-unknown`:** Compiled via LLVM + `wasm-ld` (LLVM 18 on Linux x86-64; LLVM 23 on macOS arm64) with `-nostdlib`, compact slab/bump allocator, zero libc, zero runtime reflection, and optional `wasm-opt -Oz` where installed.
3. **Static effect specialization:** No capability vtables or mock providers survive into release builds.
4. **Numeric trap codes in release:** Instead of bundling string-formatting panic machinery, release builds trap with compact numeric codes (`0..=17`; see [02-memory-and-tables.md](02-memory-and-tables.md#6-standardized-runtime-trap-codes)).
5. **Opt-in history (`BuildProfile::Release`):** Programs without `@world`/`Run`/`Tape` omit the recorder, snapshot engine, and inspector entirely; `--release` rejects reachable dev-only `Replay.*` calls.

---

## 2. Hard Budgets (`@budget`) & Inspection (`slime size`)

Performance and binary-size limits are declared directly in source and verified by the compiler/CI:

```slime
@!budget(binary_kb <= 512)
@!budget(gzip_kb <= 48)

@budget(frame_ms <= 8.0)
@render
fn draw(world: World) needs { Gpu } { ... }
```

- **`@!budget(binary_kb <= N)`** / **`@!budget(gzip_kb <= N)`**: Module-level build gates enforced in KiB (1,024-byte units); CLI `--budget-bytes N` / `--gzip-budget-bytes N` enforce strict decimal byte ceilings (e.g., `1000000`).
- **`@budget(frame_ms <= N)`**: Frame-budget annotation for target workloads and devices (device timing verification remains open on physical GPUs).
- **`slime size [--ledger] [--why --source FILE --target native|web] [--diff OLD]`**: Prints raw decimal bytes first (plus explicit `KiB`), per-section and per-function breakdowns, machine-readable byte attribution ledgers (`application`, `release_runtime`, `host_glue`, `private_dependency`, `asset`, `container_overhead`, `unassigned`; `0eff38d`), and before/after build diffs.
- **`slime inspect layout <file|pkg> --type NAME --target native|web`**: Reports CPU/ABI offsets, padding, SoA column strides, and GPU `std140`/`std430` layout conversions.
- **`slime inspect draw`**: Reports which SoA table fields a draw reads, pruned columns, logical upload bytes, and Naga shader sizes.

---

## 3. Drop-In Interop (TypeScript/WASM & C ABI)

Functions intended for external hosts use `@export` (optionally overriding the exported symbol with `@export("symbol_name")`):

```slime
@export
pub fn step_body(pos: vec2, vel: vec2, dt: f32) -> vec2 {
    pos + vel * dt
}

@export("slime_physics_step")
pub fn step_batch(mut pos: [vec2], vel: [vec2], dt: f32) {
    let n = min(pos.len(), vel.len())
    for i in 0..n {
        pos[i] = pos[i] + vel[i] * dt
    }
}
```

### 3.1 TypeScript + WebAssembly (`slime build --lib --target web`)
Emits standalone artifacts with zero npm runtime dependencies:
1. `<pkg>.wasm` — stripped freestanding WebAssembly binary (plus adjacent `<pkg>.wasm.sym` sidecar for attribution, never loaded at runtime).
2. `<pkg>.d.ts` / `<pkg>.d.mts` — exact typed TypeScript declarations for exported functions, structs, enums, `Result` error unions, and slice views.
3. `<pkg>.mjs` — tiny wrapper importing the emitted content-hashed `slime_host.<sha256>.mjs` runtime (`SlimeTrapError` extends `WebAssembly.RuntimeError`; `Result<T, E>` / `Option<T>` use `u32` tags at offset `0` with `Ok=0`/`Err=1` and payload at offset `8`). Always rebuild `.wasm`, `.mjs`, and `.d.ts` together.

### 3.2 C ABI (`slime build --lib --target c`)
Emits a static/shared native library plus a clean `<pkg>.h` header:
- Explicit ownership rules (`slime_free_*` generated for owned returned allocations).
- `Result<T, E>` lowers to a tagged status struct (matching `slime_trap_code` conventions in `runtime/slime-rt-c/slime_rt.h`).
- Payload enums expose `Enum_Variant` integer constants and an `int32_t tag` field. The header does not invent an `EnumTag` typedef, leaving that valid user type name available. C clients that used the earlier generated typedef can read or write the tag as `int32_t`.
- Slices lower to `(const T* ptr, size_t len)` / `(T* ptr, size_t len)`.
- All `@export` signatures must use ABI-stable types (scalars, math vectors/matrices, `@copy` `repr(C)` structs, slices, `Result<T, E>`, `Option<T>`, and opaque handles).

### 3.3 Foreign Imports (`extern "c"`)
Slime code itself has **no `unsafe` blocks**. Audited native/host functions enter through `extern "c"` declarations inside host adapter modules:

```slime
@no_alloc
extern "c" fn slime_host_sinf(x: f32) -> f32
```

Rules:
- `extern "c"` declarations cannot enter `@gpu` shaders.
- Calling an `extern "c"` function from `@no_alloc` requires explicit `@no_alloc` attestation on the declaration.
- Calling raw `extern "c"` code inside a pure `@step` is disallowed unless wrapped in a `capability` provider (so replay stays deterministic and auditable).

---

## 4. Replay-Native Live Development (`slime dev`)

Instead of Mun-style GC heap rewriting or positional field-rename heuristics, `slime dev` exploits flat zero-GC memory and explicit `needs` capabilities:

1. **Automatic `.tape` recording & ring-buffer snapshots:**
   - Captures the tiny stream of typed inputs/events per tick and periodic canonical world snapshots.
   - Explicit history budget evicts optional write traces before checkpoints and never silently discards pinned regression tests.
2. **Three editing modes (always shown explicitly):**
   - **Continue (body-only or `@gpu` shader edit):** `slime-db` + `slime-cranelift` recompile only the modified function (`<20 ms` target), or `slime-gpu` rebuilds only the shader pipeline, committing atomically at a tick boundary with no active old frames. Visual edits re-render the current frozen state without rerunning physics.
   - **Branch (behavior edit while scrubbed to tick `t`):** Forks from `state[t]` (`inputs[t]` onward), preserving the original history prefix so you can compare old vs. new outcomes side-by-side (`diff`) before accepting.
   - **Replay (schema / initial-state / input edit):**
     - Strict deterministic upgrades (adding a field with an explicit `= default_expr`, removing a field, or reordering fields with identical names/types) transform flat SoA columns with zero guessing and validate all `where` invariants.
     - Field renames, type changes, or initial-state changes **never** use positional/type heuristics and **never** silently zero-fill fields. Instead, Slime fast-replays the recorded `.tape` through the real constructor headlessly and resumes at the same tick with 100% valid invariants.
3. **Failure isolation:** A compile error, failed refinement check, invalid shader, trap during preview, or failed migration leaves the last working build, state, rendered output, and pending effects completely untouched.

### 4.1 `.tape` Artifact Policy
- Portable `.tape` headers record: format version, world/input/params schema hashes, execution profile (`Local`/`Portable`/`Presentation`), tick rate, seed, code/asset identities, events (0-based tick + sequence + typed payload), recorded effect responses (matched by request ID + normalized args), branch ancestry, and optional assertions.
- Imported `.tape` files are treated as **untrusted data** with explicit size/work limits—they **never** automatically execute embedded code.
- Local acceleration caches (checkpoints, write traces, rendered frames) live separately from portable `.tape` fixtures.

---

## 5. CLI Command Surface (v0.3.0-dev.2 Shipped)

```text
slime vendor <package> --into <client>               Install a pinned source package offline
slime new <name> [--template app|game|lib]           Scaffold a new Slime project
slime check <file|pkg> [--locked] [--offline] [--json]
                                                     Parse, resolve, and type-check source or package
slime upgrade-diff OLD NEW [--consumer DIR]... [--repin] [--json]
                                                     Check package changes and consumers (exit 3 on breakage)
slime fmt <file> [--check]                           Format source (or verify formatting)
slime run <file> [--fn F] [--arg T:V] [--backend vm|jit|native] [--json]
                                                     Compile and execute a Slime function
slime test <file|pkg> [--filter PAT] [--locked] [--offline] [--json]
                                                     Run all `test "name" { ... }` blocks in VM
slime build <file|pkg> [--target native|web|c] [--lib] [--window] [--release|--dev] [--debug]
                 [--opt size|speed] [--simd128 (web)] [--host-allocator (web)]
                 [--locked] [--offline] [--emit-iface] [--out DIR] [--emit-llvm]
                 [--emit-shaders] [--bundle-html] [--budget-bytes N]
                 [--gzip-budget-bytes N] [--budget-kib N] [--gzip-budget-kib N] [--json]
                                                     Build native/X11, WebAssembly, shader, or C-ABI output
slime size <binary> [--ledger] [--diff OLD] [--budget-bytes N] [--gzip-budget-bytes N]
              [--budget-kib N] [--gzip-budget-kib N] [--json]
                                                     Inspect decimal bytes, ledger, or build diff
slime size <binary> --why [--source FILE] [--target native|web] [--json]
                                                     7-category attribution report (incl. container_overhead)
slime inspect layout <file|pkg> --type NAME [--target native|web] [--json]
                                                     Inspect CPU/ABI/SoA/GPU struct or enum layout
slime inspect draw <file> [--json]                   Inspect SoA draw bindings & Naga shaders
slime query <file|pkg> explain-allocation [--fn NAME] [--offset N] [--json]
                                                     Explain shortest allocation path for @no_alloc
slime query <file> <kind> [--offset N] [--json]      Incremental DB query for IDE/agent tooling
slime dev <file> [--fn F] [--once|--watch] [--max-reloads N] [--json]
                                                     Live Cranelift hot-swap + Naga shader reload
slime replay <file> --tape T [--tick N] [--init F] [--step F] [--params F] [--json]
                                                     Replay a recorded `.tape` and inspect tick N
slime branch <orig> --tape T --after N --candidate C [--observe F] [--json]
                                                     Branch from tick N onto edited code & trace diff
slime compare <orig> <edited> --tape T [--after N] [--observe F] [--json]
                                                     Diff baseline vs edited outcome over a `.tape`
slime keep <orig> --tape T --candidate C --after N --out OUT.slime [--observe F]
                                                     Emit a runnable `.slime` regression test
slime lsp                                            Run Slime LSP 3.17 server over stdio
```

*(Note: `slime bench` remains planned; benchmarks run via `node bench/run_benchmarks.mjs`.)*
