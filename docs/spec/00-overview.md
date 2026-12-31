# Slime Specification — 00 · Overview and Design (compiler 0.0.10)

<!-- BEGIN GENERATED: spec_overview_facts -->
Compiler version: **`0.0.10`** (independent of language editions `0.4`, `0.5`; legacy manifest alias `"2026"` maps to `"0.4"`; omitted package `edition` defaults to `"0.4"`, standalone files default to `"0.5"`). Workspace crates: **28** · Keywords: **36** · Embedded `std.*` modules: **56** · Packages: **39** · App manifests: **41** · CLI subcommands: **45** · MCP tools: **16** · Target profiles: **29** · Diagnostics: **253** · C ABI: **`1.0.0`** · Trusted obligations: **19** · Conformance rows: **1087** (77 feature, 1010 library).
<!-- END GENERATED: spec_overview_facts -->

The language edition is set separately in each package’s `slime.toml`. Use `edition = "0.5"` for string interpolation and explicit `Console` effects. Omitting the edition or using the legacy value `"2026"` selects `"0.4"`. Standalone `.slime` files outside any package default to `"0.5"`. Keep the package’s own version independent of both compiler version and language edition.

See [01 · Grammar and types](01-grammar-and-types.md), [02 · Memory, exclusivity, views, and `@linear`](02-memory-and-tables.md), [03 · CPU and GPU shaders](03-gpu-and-shaders.md), [04 · Capabilities, `.slimerun`, and verification](04-capabilities-and-worlds.md), [05 · Interop, packages, cartridges, and CLI](05-interop-and-budgets.md), [06 · Portable standard library](06-portable-stdlib.md), and [07 · Streaming and codecs](07-streaming-and-codecs.md).

Reference chapters: [08 · Concurrency and structured tasks](reference/08-concurrency-model.md), [09 · ABI rules and stability tiers](reference/09-abi-and-stability.md), [10 · Editions, version independence, and incompatibilities](reference/10-editions-and-compat.md), and [11 · Core Slime and independent front ends](reference/11-core-slime-and-frontends.md).

Generated catalogs (never hand-edited; verified by `python3 tools/spec_facts.py --check`): [diagnostics](generated/diagnostics.md), [target matrix](generated/targets.md), [CLI & MCP tools](generated/cli-and-mcp.md), [stdlib, packages & apps](generated/stdlib-and-packages.md), [trap codes, keywords & ABI](generated/trap-codes-and-abi.md), [numbered rule index](generated/rule-index.md), and [facts.json](generated/facts.json).

Slime is a **zero-GC, lifetime-free, data-oriented systems language** for sub-megabyte (`< 1,000,000 B`) interactive apps, unified CPU/GPU compute, real-time `@no_alloc` DSP, deterministic flight-recorded services, and drop-in Web, C, Swift, Rust, Windows MSVC, `AudioWorklet`, and CLAP engine cartridges from one codebase.

Opt-in deterministic replay (`.slimerun` / `SLMRUN01`, `@world`, `Tape<I>`, `Run<W, I>`), verification (`forall`, `std.verify`, `std.sim`), and multicore concurrency (`slime-tasks`) add **zero bytes** to default `--release` builds that omit them.

---

## 1. Six Interlocking Design Pillars

1. **Zero-GC Value Memory, Returned Views, `Owned<V>`, `columns<T>`, `table<T>`, and `@linear`**
   - Single ownership, move-by-default heap types, opt-in `@copy`, call-site `mut`/`take` modes, lifetime-free returned **`view T` / `mut T`** with contextual **`from`**, **`view struct`**, 8-byte **`StrSpan` / `ByteSpan`** (`StrSpan64` 16 B), movable zero-copy **`Owned<V>`**, full-record collection views (`Option<view V>`, `.entry`, `map[k]`), non-`Copy` `Vec<T>` place indexing, and the static **Law of Exclusivity**.
   - Deterministic MIR RAII drops—including recursive heap-backed containers—with **zero `'a` lifetimes**, plus monomorphized generic trait calls, `comptime` schema reflection (`T.fields`, `T.variants`), const-generic integer arithmetic (`[T; N + 1]`), and Edition `0.5` string interpolation + `@no_alloc` `fmt_into`.
   - Handle-free dense SoA **`columns<T>`** sits alongside generational **`table<T>`** (`Id<T>`). Opt-in **`@linear`** handles prevent silent scope-exit drops (`E_LINEAR_UNCONSUMED`).

2. **Explicit Unified CPU + GPU Compute (`@gpu` via Naga 24)**
   - Pure, `@no_alloc` Slime functions compile directly to vertex, fragment, and compute shaders via **Naga IR → WGSL / SPIR-V / MSL / HLSL**.
   - Shared `@copy` structs, `@storage` helper forwarding, `@cpu_gpu` dual kernels, `@interpolate(flat)`, explicit `@binding(group, slot)` collision checks (`E0331`), pre-Naga derivative/barrier uniformity (`E_GPU_DIVERGENT_DERIVATIVE`, `E_GPU_DIVERGENT_BARRIER`), `E_GPU_BINDING_ALIAS`, `slime gpu cost`, and a deterministic `slime-vm` `--gpu-oracle`.

3. **Explicit Capabilities, OS/Test Sandboxing & Single Error Channel**
   - External effects (`Gpu`, `Input`, `Audio`, `Clock`, `Window`, `Fs`, `Net`, `Random`, `Env`, `Args`) appear in `uses { ... }` and specialize statically via `with { ... }`. See the [capability table](04-capabilities-and-worlds.md) for the source operations available with each provider.
   - Error handling uses one value channel: `Result<T, E>` (and `Option<T>`) with `?`. There is no `null` and there are no exceptions.

4. **Deterministic Replay, `0 ULP` Math, Safety & Verification Contracts**
   - Checked integer arithmetic everywhere (debug and release), transitive `@no_alloc`, `where` refinements, **CORE-MATH `0 ULP`** `f32`/`f64` math with canonical NaNs (opt-in `@fast_math`), `forall` shrinking, `std.verify`, `std.sim`, and Cranelift `--jit-verify`.
   - 3-tier **`.slimerun` (`SLMRUN01`)** flight recording, `Secret<T>` scrubbing, CoW checkpoints, `last-write` provenance, DAP debugging, differential **`slime prove`**, and `@!budget(...)` / `slime size --why` decimal byte attribution.

5. **Safe FFI, Trust Cards & Universal Engine Cartridges**
   - **`slime bind`** generates `@linear` C11 bindings with `trusted = true` and `links = [...]` (`E0221` unless trusted); Ed25519 **Trust Cards** guard `slime add` / `publish` across capability-sandboxed packages (see [generated package catalog](generated/stdlib-and-packages.md)).
   - One `slime build --lib --target <T>` packages **Web (`wasm32+simd128`)**, **`AudioWorklet`**, **CLAP 1.2**, **C11/C++17**, **Swift `.xcframework`**, **Safe Rust**, and **Windows x86-64 MSVC**.

6. **Instant Incremental Loop & Agent Kit**
   - Symbol-projection & `T.fields` shape hashing in `slime-db`, `slime fix` (incl. `--edition 0.5`), `slime context`, `slime guide`, `slime mcp` (see [generated CLI & MCP catalog](generated/cli-and-mcp.md)), `slime explain codegen`, and `< 100 ms` state-preserving `slime dev` hot-reload.

---

## 2. Differentiation Summary

| Dimension | **Rust** | **Zig / Odin** | **C++ / Shader Glue** | **Slime v0.5** |
| :--- | :--- | :--- | :--- | :--- |
| **Memory safety** | Borrow checker + `'a` + `unsafe` | Manual alloc/free | Manual / RAII + UB | Zero-GC exclusivity + `view`/`from` + `Owned<V>` + `columns<T>`/`table<T>` + `@linear` (no `'a`) |
| **CPU + GPU** | External crates + separate WGSL | Separate shaders | Separate HLSL/MSL/GLSL | Explicit `@gpu`/`@cpu_gpu` via Naga IR, uniformity checks, `gpu cost` & VM oracle |
| **Effects & errors** | Ambient I/O + `Result<T, E>` | Ambient I/O + error unions | Ambient I/O + exceptions/codes | Explicit `uses`/`with` (OS `run`, sandboxed `test`); single `Result<T, E>` + `Option<T>` + `?` |
| **Replay & math** | External `rr`/proptest/libm | External tools | External sanitizers/fuzzers | `.slimerun`, `slime prove`, `Sim`, `forall`, `std.verify`, `0 ULP` CORE-MATH |
| **Cartridge targets** | `wasm-bindgen` + `cbindgen` + `uniffi` | Manual headers / glue | Manual per-OS/plugin SDKs | One CLI: Web, Worklet, CLAP, C, Swift `.xcframework`, Safe Rust, MSVC + `slime bind` |

---

## 3. Prior Art & Design Lineage

Slime builds openly on proven ideas from systems languages and compiler research while combining them around a distinct thesis:

- **Rust:** `Result`/`Option`/`?`, traits, monomorphization, and CFG/MIR ownership and drop verification.
- **Hylo (Val) & Swift:** Mutable value semantics (`mut`/`take` parameter modes) and the static Law of Exclusivity for compile-time memory safety without `'a` lifetime annotations.
- **Odin & ECS game engines:** Data-oriented Structure-of-Arrays (`columns<T>`) and generational `table<T>` (`Id<T>`) storage as first-class language primitives.
- **Austral & Blood:** Opt-in `@linear` must-consume resource handles, explicit capability injection (`uses`/`with`), and built-in property shrinking and finite-state verification—while Slime diverges toward plain Git-native source files, a single value-based `Result` error channel, unified Naga `@gpu` shaders, static transitive `@no_alloc` DSP, and `< 50 KB` multi-host Engine Cartridges.

---

## 4. Explicit Non-Goals (v0.5)

To hold this specification at or below **22 pages** and keep the compiler auditable:

- **No custom optimizing backend:** Release native and `wasm32` target **LLVM**; dev/hot-swap targets **Cranelift** / `slime-vm`; GPU targets **Naga 24**.
- **No GC, no `'a` lifetimes, no `unsafe` in `.slime` source, no `null`, and no exceptions.**
- **No magic single-body CPU/GPU OpenCL illusion** — `@gpu(compute)` and `@cpu_gpu` stay explicit while sharing structs, math, layouts, and the VM oracle.
- **No arbitrary user macros, no dependent-type SMT prover (SMT-LIB2 export is opt-in), and no self-hosting in v0.5.**
- **`T10` shipped (`6f4a1ca`):** Atomic acyclic `Shared<T>`, borrowed `dyn Trait`, owned `Box<dyn Trait>`, stored `Fn`/`FnMut`/`FnOnce` closures, operator traits, fused iterator chains, `From` on `?`, and struct update `..prev` are live across frontend and all 4 CPU backends (`0 B` when unused).

---

## 5. Specification Index & Conventions

| Chapter | Normative Contents |
| :--- | :--- |
| [00-overview.md](00-overview.md) | Positioning, pillars, differentiation, prior art, non-goals |
| [01-grammar-and-types.md](01-grammar-and-types.md) | Lexing, EBNF grammar, const generics `[T; N]`, math types, overflow, `Result`/`Option`/`?` |
| [02-memory-and-tables.md](02-memory-and-tables.md) | Ownership, exclusivity, `columns<T>`, `table<T>`, recursive drops, `mut` captures, `@linear`, `@no_alloc`, traps |
| [03-gpu-and-shaders.md](03-gpu-and-shaders.md) | `@gpu`, `@workgroup_var`, barrier uniformity, `gpu_buf<T>`/`gpu_columns<T>` exclusivity, `std140`/`std430`, VM oracle |
| [04-capabilities-and-worlds.md](04-capabilities-and-worlds.md) | `uses`/`with`, `forall` shrinking, `std.verify`, opt-in `@world`/`Tape<I>`/`Run<W, I>`, multi-rate audio |
| [05-interop-and-budgets.md](05-interop-and-budgets.md) | 7 cartridge targets, `slime bind`/Trust Cards, `--target-cpu`/`--simd128`, `@budget`, `slime size --why`, `slime dev`, `.slimerun`/`mcp`, v0.5 CLI surface |

- **0-based tick indexing:** Tick `0` holds the initial world state; `inputs[t]` (`0 <= t < N`) transitions `state[t]` → `state[t + 1]`.
- **Normative keywords:** "must", "must not", and "cannot" denote compile-time errors or hard runtime invariants.
- **Code verification:** Every ` ```slime ` block across `docs/spec/*.md` and `skills/slime/SKILL.md` is verified offline by `tools/check_docs_codeblocks.sh` (zero `ignore` blocks).
