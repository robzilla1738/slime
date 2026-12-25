# Slime Specification — 00 · Overview and Design (v0.4)

This 6-chapter specification is the frozen v0.4 language contract (`<= 22 pages`). See [01 · Grammar and types](01-grammar-and-types.md), [02 · Memory, exclusivity, columns, and `@linear`](02-memory-and-tables.md), [03 · CPU and GPU shaders](03-gpu-and-shaders.md), [04 · Capabilities, worlds, and verification](04-capabilities-and-worlds.md), and [05 · Interop, cartridges, and budgets](05-interop-and-budgets.md).

Slime is a **zero-GC, lifetime-free, data-oriented systems language** for sub-megabyte (`< 1,000,000 B`) interactive apps, unified CPU/GPU compute, real-time `@no_alloc` DSP, and drop-in Web, C, Swift, Rust, Windows MSVC, `AudioWorklet`, and CLAP engine cartridges from one codebase.

Opt-in deterministic replay (`@world`, `Tape<I>`, `Run<W, I>`) and property/model verification (`forall`, `std.verify`) add **zero bytes** to `--release` builds that omit them.

---

## 1. Six Interlocking Design Pillars

1. **Zero-GC Value Memory, `columns<T>`, `table<T>`, and Opt-In `@linear`**
   - Single ownership, move-by-default heap types (`String`, `Vec<T>`, `Map<K, V>`, `Set<T>`, `table<T>`, `columns<T>`), opt-in `@copy` POD types, call-site `mut`/`take` modes, non-`Copy` `Vec<T>` place indexing (`v[i].field`), text-keyed `Map`/`Set`, first-class closure variables, and the static **Law of Exclusivity**.
   - Deterministic MIR RAII drops—including recursive heap-backed containers (`Vec<Rec<T>>`)—with **zero `'a` lifetimes**, plus monomorphized generic trait method calls (`T: Trait`) and zero-overhead built-in `print`/`println`.
   - Handle-free dense SoA **`columns<T>`** with disjoint `cols.project(...)` views sits alongside generational **`table<T>`** (`Id<T>`). Opt-in **`@linear`** types prevent silent scope-exit drops on critical handles (`E_LINEAR_UNCONSUMED`).

2. **Explicit Unified CPU + GPU Compute (`@gpu` via Naga 24)**
   - Pure, `@no_alloc` Slime functions compile directly to vertex, fragment, and compute shaders via **Naga IR → WGSL / SPIR-V / MSL / HLSL**.
   - Shared `@copy` structs, `@no_alloc` math helpers, `columns<T>`/`table<T>` column pruning, `@workgroup_var` shared memory, `Gpu.workgroup_barrier()` uniformity checking (`E_GPU_DIVERGENT_BARRIER`), GPU storage binding exclusivity (`E_GPU_BINDING_ALIAS`), and a deterministic `slime-vm` `--gpu-oracle`.

3. **Explicit Capabilities & Single Error Channel**
   - External effects (`Gpu`, `Input`, `Audio`, `Clock`, `Window`, `Fs`, `Net`, `Random`) appear in `needs { ... }` and specialize statically via `provide { ... }`.
   - Error handling uses one channel: `Result<T, E>` (and `Option<T>`) with `?`. There is no `fails` keyword, `null`, or exceptions.

4. **Hard Performance, Safety, and Verification Contracts**
   - Checked integer arithmetic everywhere (debug and release), transitive `@no_alloc` checks, `where` refinements, `--target-cpu`, `--simd128`, enum SROA, and canonical loop check elision.
   - Built-in seeded **`forall`** property tests with coverage-guided shrinking, `slime keep --replay`, **`std.verify`** model checking, and Cranelift **`--jit-verify`**.
   - `@!budget(...)` and `slime size --why` enforce strict decimal byte budgets (`0 B` unassigned target).

5. **Universal Engine Cartridges**
   - One `slime build --lib --target <T>` packages **Web (`wasm32+simd128`)**, **Web `AudioWorklet`**, **CLAP 1.2**, **C11/C++17**, **Apple Swift `.xcframework`**, **Safe Rust**, and **Windows x86-64 MSVC** from one locked package, with cross-OS bit-identical `.wasm` output.

6. **Instant Incremental Loop & Glass-Box Inspection**
   - Symbol-projection hashing in `slime-db`, item recovery fences in `slime-syntax`, and reference-counted MIR specialization GC drive low-latency editing and LSP code lenses.
   - `slime map`, `slime explain`, `slime explain codegen`, and `slime dev` live Cranelift/Naga hot-swap keep both humans and coding agents grounded in exact compiler facts.

---

## 2. Differentiation Summary

| Dimension | **Rust** | **Zig / Odin** | **Blood** | **Slime v0.4** |
| :--- | :--- | :--- | :--- | :--- |
| **Memory safety** | Borrow checker + `'a` + `unsafe` | Manual alloc/free | Value semantics + inferred borrows | Zero-GC exclusivity + `columns<T>`/`table<T>` + opt-in `@linear` (no `'a`) |
| **CPU + GPU** | External crates | Separate shaders | Separate shaders | Explicit `@gpu` via Naga IR, `@workgroup_var`, binding exclusivity & VM oracle |
| **Error channel** | `Result<T, E>` + `?` | Error unions | Effects / handlers | Single channel: `Result<T, E>` + `Option<T>` + `?` |
| **Verification** | External proptest/loom | External tools | Tests | Built-in `forall` shrinking, `keep --replay`, `std.verify`, `--jit-verify`, opt-in `@world` |
| **Cartridge targets** | `wasm-bindgen` + `cbindgen` | Manual headers | Binaries / WASM | One CLI: Web, Worklet, CLAP, C, Swift `.xcframework`, Safe Rust, MSVC |

---

## 3. Explicit Non-Goals (v0.4)

To hold this specification at or below **22 pages** and keep the compiler auditable:

- **No custom optimizing backend:** Release native and `wasm32` target **LLVM**; dev/hot-swap targets **Cranelift** / `slime-vm`; GPU targets **Naga 24**.
- **No GC, no `'a` lifetimes, no `unsafe` in `.slime` source, no `null`, no exceptions, no `fails` effect channel.**
- **No magic single-body CPU/GPU OpenCL illusion** — `@gpu(compute)` stays explicit while sharing structs, math, layouts, and the VM oracle.
- **No dependent-type SMT prover, no user macros, no multi-OS GUI toolkit, no broad backend stdlib, and no self-hosting in v0.4.**

---

## 4. Specification Index & Conventions

| Chapter | Normative Contents |
| :--- | :--- |
| [00-overview.md](00-overview.md) | Positioning, pillars, differentiation, non-goals |
| [01-grammar-and-types.md](01-grammar-and-types.md) | Lexing, EBNF grammar, const generics `[T; N]`, math types, overflow, `Result`/`Option`/`?` |
| [02-memory-and-tables.md](02-memory-and-tables.md) | Ownership, exclusivity, `columns<T>`, `table<T>`, recursive drops, `mut` captures, `@linear`, `@no_alloc`, traps |
| [03-gpu-and-shaders.md](03-gpu-and-shaders.md) | `@gpu`, `@workgroup_var`, barrier uniformity, `gpu_buf<T>`/`gpu_columns<T>` exclusivity, `std140`/`std430`, VM oracle |
| [04-capabilities-and-worlds.md](04-capabilities-and-worlds.md) | `needs`/`provide`, `forall` shrinking, `std.verify`, opt-in `@world`/`Tape<I>`/`Run<W, I>`, multi-rate audio |
| [05-interop-and-budgets.md](05-interop-and-budgets.md) | 7 cartridge targets, `--target-cpu`/`--simd128`, `@budget`, `slime size --why`, `slime dev`, v0.4 CLI surface |

- **0-based tick indexing:** Tick `0` holds the initial world state; `inputs[t]` (`0 <= t < N`) transitions `state[t]` → `state[t + 1]`.
- **Normative keywords:** "must", "must not", and "cannot" denote compile-time errors or hard runtime invariants.
- **Code verification:** Every ` ```slime ` block across `docs/spec/*.md` and `skills/slime/SKILL.md` is verified offline by `tools/check_docs_codeblocks.sh` (zero `ignore` blocks).
