# Slime specification — 00 · Overview and design

The v0.2 specification is the compatibility baseline. Chapters in this branch also document v0.3 development changes. See [grammar and control flow](01-grammar-and-types.md), [borrow rules](02-memory-and-tables.md), [GPU resources](../v0.3-gpu-resources.md), [interop](05-interop-and-budgets.md), [v0.2 compatibility & migration](../v0.3-compat.md), and the [platform & shader matrix](../v0.3-platforms.md). The [remaining work](../v0.3-remaining.md) distinguishes verified behavior from open release gates; the [five call and loan defects](../v0.3-open-call-order.md) were fixed at `9986c29`.

Slime is a **fast, memory-safe, zero-GC, data-oriented systems language for building sub-megabyte (`< 1,000,000 B`) native desktop apps, web apps, games, creative tools, audio/DSP, and drop-in WASM or C libraries from one codebase.**

Opt-in deterministic replay (`@world`, `Tape<I>`, `Run<W, I>`, `slime replay`/`branch`/`compare`/`keep`) is a **zero-release-overhead verification and debugging superpower** built naturally on top of Slime's flat value/SoA memory model and explicit capabilities—never the mandatory center or identity of every program. A math library, audio synthesizer, or physics kernel uses ordinary functions, structs, enums, and `Result<T, E>` with zero world or replay machinery linked into the binary.

---

## 1. Six Interlocking Design Pillars

1. **Zero-GC Value Memory & First-Class SoA `table<T>`**
   - Single ownership with move-by-default for heap-owning types (`Vec`, `String`, `Map`, `Set`, `table`), `@copy` for POD values, call-site `mut` inout parameters, and the static **Law of Exclusivity**.
   - Deterministic RAII drops inserted in MIR—no tracing GC, no reference-counting cycles, and **no `'a` lifetime annotations**.
   - Entity graphs, particle pools, scene trees, and UI nodes live in first-class typed **`table<T>`** collections stored automatically as dense Structure-of-Arrays (SoA) columns and indexed by generational handles (`Id<T>`).

2. **Unified CPU + GPU Programming (`@gpu` via Naga IR)**
   - Pure, `@no_alloc` Slime functions compile directly to vertex, fragment, and compute shaders via **Naga IR → WGSL / SPIR-V / MSL / HLSL**.
   - Shared structs, pure helper functions, and zero-copy SoA `table<T>` column views eliminate duplicated shader code and manual vertex/buffer glue, with std140/std430 layouts verified once at compile time.

3. **Explicit Capabilities & Static Specialization (`needs` / `provide`)**
   - Side effects (`Gpu`, `Input`, `Audio`, `Clock`, `Window`, `Fs`, `Net`, `Random`) are declared in function signatures with `needs { ... }` and satisfied at composition boundaries with `provide { ... }`.
   - Static monomorphization eliminates dynamic dispatch and mock code from release builds.
   - Error handling uses a **single error channel**: `Result<T, E>` (and `Option<T>`) with `?` propagation. There is no separate `fails` keyword and no exceptions.

4. **Hard Performance & Safety Contracts**
   - Checked integer arithmetic by default in **both** debug and release builds (explicit `.wrapping_*` / `.saturating_*` / `.checked_*` methods for alternative semantics).
   - Transitive static **`@no_alloc`** checking for audio callbacks, hot inner loops, and GPU shaders.
   - Lightweight `where` refinement predicates and `.check(...)` constructors.
   - Compile-time and CI-enforced **`@budget(binary_kb <= N)`**, **`@budget(gzip_kb <= N)`**, and **`@budget(frame_ms <= N)`** budgets, inspected with `slime size`.

5. **Zero-Cliff Deployment & Interop**
   - Standalone **<1 MB** native executables (via LLVM) and freestanding WebAssembly/WebGPU bundles (down to **154 B** compute kernels and **48 KB** single-file interactive `.html` apps).
   - Drop-in **TypeScript + WASM** packages (generated `.d.ts` + zero-dependency loader) and **C11/C++17 ABI** libraries (generated `.h` with `static_assert` layout checks).

6. **Opt-In Replay & ~3 ms Live Hot-Swap**
   - In `slime dev`, function/shader edits swap live in place (`~3 ms` median via Cranelift JIT + Naga), without restarting the running app or resetting live state.
   - Programs that explicitly annotate `@world` (plus `@step`, optional `@render`, and optional typed `@params`) can also record immutable `Tape<I>` / `Run<W, I>` histories to rewind, branch, compare (`diff` / write-trace pinpointing), minimize failing inputs, and keep regression tests. Release builds that do not opt into history omit it completely.

---

## 2. Differentiation Matrix

| Dimension | **Rust** | **Zig / Odin** | **Mun** | **Blood** | **Slang / WGSL** | **Slime v0.2** |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **Primary role** | General systems | Manual systems | Embedded scripting | General monorepo systems | Shaders only | Interactive native, web, GPU, DSP, & drop-in libraries |
| **Memory safety** | Borrow checker + `'a` + `unsafe` | Manual (`alloc`/`free`) | Tracing GC (`struct(gc)`) | Value semantics + inferred borrows | Fixed GPU buffers | Zero-GC value semantics + exclusivity + SoA `table<T>` + `Id<T>` |
| **CPU + GPU** | External (`rust-gpu`) | Separate shaders | No | Separate WGSL/wgpu | GPU only | First-class `@gpu` via Naga IR sharing structs, helpers, & SoA columns |
| **Error handling** | `Result<T, E>` + `?` | Error unions | Runtime errors | Effects / handlers | None / flags | Single channel: `Result<T, E>` + `Option<T>` + `?` |
| **Live coding** | Rebuild / relink | Manual DLL reload | GC heap-patching + heuristics | Fast `check` & VM `test` | Shader reload | **~0.5–4 ms** fn swap + shader rebuild + opt-in `.tape` replay |
| **Programmable history** | External crates | Manual | No | Deterministic `Fs`/`Clock` | No | Opt-in `@world`, `Tape<I>`, `Run<W, I>`, `branch`, `diff`, zero release cost |
| **Web / drop-in libs** | Heavy unless tuned | Native / WASM | Native host only | Binaries / WASM | WebGPU shaders | `< 1,000,000 B` standalone native/web, typed TS/WASM & C-ABI libs |

---

## 3. Explicit Non-Goals (v0.2)

To keep the language small, auditable (~10–15 pages of spec), and shippable:

- **No custom optimizing backend:** Release native and freestanding `wasm32` codegen target **LLVM** (LLVM 18 on Linux x86-64; LLVM 23 verified locally on macOS arm64); live dev targets **Cranelift** / MIR VM; GPU shaders target **Naga 24**.
- **No garbage collector and no heuristic heap-patching.**
- **No lifetime annotations (`'a`), no inheritance, no `null`, no exceptions, no `unsafe` blocks in `.slime` source** (foreign code lives strictly behind `extern "c"` host adapter declarations).
- **No separate `fails` effect channel** (`Result<T, E>` + `?` is the single error channel).
- **No user macros or arbitrary compile-time I/O** in v0.2.
- **No implicit numeric narrowing or hidden coercions.**
- **No self-hosting in v0.2:** The reference compiler is written in Rust.

---

## 4. Specification Index

| Document | Contents |
| :--- | :--- |
| [00-overview.md](00-overview.md) | Positioning, pillars, differentiation, non-goals |
| [01-grammar-and-types.md](01-grammar-and-types.md) | Lexical structure, EBNF grammar, types, math vectors/matrices, generics, `match`, overflow, `Result`/`Option`/`?` |
| [02-memory-and-tables.md](02-memory-and-tables.md) | Ownership, `@copy`, call-site `mut`, Law of Exclusivity, RAII drops, SoA `table<T>`, `Id<T>`, `retain_mut`, `pair_mut`, deterministic `Map`/`Set`, `@no_alloc` |
| [03-gpu-and-shaders.md](03-gpu-and-shaders.md) | `@gpu(vertex\|fragment\|compute)`, shared structs & helpers, zero-copy SoA column views, std140/std430 layouts, Naga lowering |
| [04-capabilities-and-worlds.md](04-capabilities-and-worlds.md) | `needs` / `provide`, opt-in `@world`/`@step`/`@render`/`@params`, `Tape<I>`, `Run<W, I>`, 0-based ticks, determinism profiles, sub-tick & audio rates |
| [05-interop-and-budgets.md](05-interop-and-budgets.md) | `<1 MB` targets, TS/WASM & C-ABI exports, `@budget`, `slime size`, `slime dev` live swap & replay, CLI surface |
| [../v0.2-report.md](../v0.2-report.md) | Ticket 12 v0.2 engineering report: closure table, byte ledger, Rust benchmarks, trusted boundary catalogue & v0.3 gaps |
| [../v0.3-compat.md](../v0.3-compat.md) | v0.2.0 (`70c5170`) compatibility, migration steps, and empirical comparisons |
| [../v0.3-platforms.md](../v0.3-platforms.md) | Platform and shader support matrix (generation vs compilation vs execution vs display) |
| [../v0.3-release-size.md](../v0.3-release-size.md) | Checked release sizes and 7-category byte attribution ledger |
| [../architecture.md](../architecture.md) | 17-crate workspace, target ABI, app contract and 19 standard CI gates |
| [../benchmarks.md](../benchmarks.md) | Reproduced v0.2 binary sizes, latencies, fuzzing evidence, Rust comparisons & known limitations |

---

## 5. Conventions

- **0-based tick indexing everywhere:** Tick `0` holds the initial world state. Input `inputs[t]` (for `0 <= t < N`) transitions state `t` to state `t + 1`.
- [Grammar and types](01-grammar-and-types.md) defines the syntax. Check examples, applications and library snippets with the shipped tools during [candidate verification](../v0.3-remaining.md#candidate-and-publication).
- **Normative keywords:** "must", "must not", and "cannot" denote compile-time errors or hard runtime invariants.
