# Slime Compiler & Runtime Architecture

The Slime v0.1 reference compiler is written in **Rust** across **16 clean workspace crates** (15 enforce `unsafe_code = "forbid"`; `slime-cranelift` enforces `unsafe_code = "deny"` and isolates its minimal JIT pointer-cast boundary strictly inside `src/trampoline.rs`). Heavy backend optimization and shader translation delegate to proven infrastructure: **LLVM 18** (native `-O3` + freestanding `wasm32`), **Cranelift 0.139** (`~2.3–4.2 ms` live hot-swap), and **Naga 24** (multi-platform GPU shaders).

---

## 1. Compilation Pipeline

```mermaid
flowchart TD
    SRC["Source (.slime)"] --> DIAG["slime-diagnostics: FileId, SourceMap, Human & JSON Renderer"]
    SRC --> SYN["slime-syntax: Lexer, Parser, AST, Formatter"]
    SYN --> DB["slime-db: Incremental sig/body Hash Query Engine"]
    DB --> LSP["slime-lsp: LSP 3.17 Stdio Server"]
    DB --> HIR["slime-hir: Two-Pass Name Resolution, Attrs, DefHash"]
    HIR --> CHK["slime-check: Types, Traits, Effects, Refinements, Exhaustiveness, Exclusivity"]
    CHK --> LOW["slime-lower: Source -> MIR, GPU IR & Interop ABI"]

    LOW --> MIR["slime-mir: Typed CFG Mid-Level IR + Safety Passes"]
    LOW --> GPU["slime-gpu: Naga 24 -> WGSL / SPIR-V / MSL / HLSL + SoA Manifest"]
    LOW --> INTEROP["slime-interop: .d.ts / .mjs / C11 .h + WASM/ELF Size & @budget"]

    MIR --> VM["slime-vm: Reference Oracle Interpreter"]
    MIR --> CL["slime-cranelift: ~3 ms Live JIT Hot-Swap"]
    MIR --> LLVM["slime-llvm: LLVM 18 IR -> Native (-O3) & Freestanding wasm32 (-Oz)"]
    VM --> REP["slime-replay: Opt-In Tape, Run, Branch, Diff, Write-Trace & Minimize"]

    LLVM --> RTN["runtime/slime-rt-c & slime-rt-native (.ppm/.png/.wav)"]
    LLVM --> RTW["runtime/slime-rt-web (slime_host.mjs, slime_app.mjs, run_wasm.mjs)"]
    GPU --> RTW
    CLI["slime-cli: Unified 15-Command `slime` Binary"] --> DB
    CLI --> LOW
    CLI --> VM
    CLI --> CL
    CLI --> LLVM
    CLI --> GPU
    CLI --> REP
    CLI --> INTEROP
    CLI --> LSP
```

---

## 2. Final 16-Crate Workspace Layout

```text
slime/
├── Cargo.toml                     # Unified 16-crate workspace (zero manifest warnings)
├── LICENSE                        # MIT license (workspace Cargo.toml: MIT OR Apache-2.0)
├── README.md                      # Systems-first overview, measured highlights & CLI table
├── docs/
│   ├── architecture.md            # This document
│   ├── benchmarks.md              # Reproduced sizes, latencies, fuzzing & known limits
│   └── spec/                      # Frozen v0.1 specification (00..05)
├── crates/
│   ├── slime-diagnostics/         # Spans, O(log N) line/col lookup, human & JSON errors
│   ├── slime-syntax/              # Lexer, recursive-descent + Pratt parser, AST, formatter
│   ├── slime-hir/                 # Two-pass AST->HIR, attr validation, DefHash
│   ├── slime-check/               # Types, exhaustiveness, caps, refinements, exclusivity
│   ├── slime-lower/               # HIR -> verified MIR, GpuModule & ExportModule
│   ├── slime-mir/                 # Typed CFG MIR + safety/layout/tree-shake passes
│   ├── slime-vm/                  # Deterministic MIR interpreter (semantic oracle)
│   ├── slime-llvm/                # LLVM 18 opaque-pointer IR (native -O3 & wasm32 -Oz)
│   ├── slime-cranelift/           # Cranelift 0.139 JIT + transactional hot-swap engine
│   ├── slime-gpu/                 # Naga 24 -> WGSL/SPIR-V/MSL/HLSL + std140/430 + SoA manifest
│   ├── slime-interop/             # TS (.d.ts/.mjs), C11/C++17 (.h), WASM/ELF size & @budget
│   ├── slime-replay/              # Opt-in Tape/Run/Branch/Diff/Minimize + ReplayCapabilityProvider
│   ├── slime-db/                  # Definition-addressed incremental sig/body hash query engine
│   ├── slime-lsp/                 # Zero-dep LSP 3.17 stdio JSON-RPC server over slime-db
│   ├── slime-stdlib/              # Embedded std/*.slime loader & verification suite
│   └── slime-cli/                 # Unified 15-command `slime` CLI binary
├── std/                           # Pure Slime stdlib: math, color, ui, audio, physics2d
├── apps/                          # 3 flagship apps: slime_asteroids, slime_synth, slime_physics_widget
├── examples/                      # 5 golden .slime examples (01..05)
├── runtime/
│   ├── slime-rt-c/                # Dual-mode hosted/freestanding C11 ABI shim (slime_rt.h/.c)
│   ├── slime-rt-native/           # Headless C11 host (Clock, Input, PCM .wav, .ppm/.png)
│   └── slime-rt-web/              # Zero-dep WASM/WebGPU host (slime_host/app, run_wasm)
├── editors/
│   └── vscode-slime/              # Zero-dep VS Code extension (TextMate + LSP client)
└── tools/
    ├── check_env.sh               # Host toolchain + ASan/UBSan + LLVM IR smoke check
    ├── bundle_web.mjs             # Directory / single-file playable .html bundler
    ├── validate_editor.mjs        # TextMate regex, 34-keyword parity & extension.js check
    └── ci.sh                      # Unified 8-gate CI & ratchet runner
```

---

## 3. Typed CFG MIR Design (`slime-mir`)

Every higher-level construct lowers to an explicit, typed Control-Flow Graph (CFG) where ownership, drops, aliasing, integer overflow checks, table operations, allocation sites, and source spans are completely explicit:

- **Types:** `Unit`, `Bool`, `I32`, `I64`, `U32`, `U64`, `F32`, `F64`, `Vec2/3/4`, `Mat4`, `Struct(StructId)`, `Enum(EnumId)`, `Tuple`, `Array(T, len)`, `Table(ElemTypeId)`, `Handle(TableId)`, `Slice/View`, function/closure references.
- **Function metadata:** `@no_alloc`, `@gpu(Vertex | Fragment | Compute)`, `@world`, `@step`, `@render`, `@params`, explicit `needs` capability set, and per-instruction `Span` for diagnostics and field-write tracing.
- **Key instructions:** `Move`, `Copy`, `BorrowMut`/`BorrowShared` (scoped, non-escaping), `CheckedAdd`/`Sub`/`Mul`/`Div`/`Neg` (trapping identically in debug & release), `Wrapping`/`Saturating` ops, float/vector/matrix ops, comparisons, struct/enum/array construction & projection, `Table` ops (`New`, `Len`, `Insert`, `TryInsert`, `Get`, `GetMut`, `SetAt`, `Remove`, `SwapRemove`, `RetainMut`, `PairMut`, `ForEachPairMut`), `Call`, `CapabilityCall`, `Alloc`/`Drop`.
- **Terminators:** `Branch`, `SwitchInt`, `Return`, `Trap(TrapCode)`.

### Static Safety & Optimization Passes
1. **MIR Verifier:** Type-checks every basic block, local, operand, terminator, interned `FuncSig`, and CFG edge.
2. **Ownership, Exclusivity & Drop Insertion:** Tracks moved-out places, rejects use-after-move, enforces the Law of Exclusivity (rejecting overlapping mutable/shared accesses to the same root or table, including structural removal during mutable iteration), and inserts deterministic RAII `Drop` instructions on scope exit, early return, and overwrite.
3. **`@no_alloc` Transitive Checker:** Walks the call-graph closure of every `@no_alloc` function and rejects direct or indirect allocating operations and unattested `extern "c"` calls.
4. **`@gpu` Subset & Layout Pass:** Enforces purity, `@no_alloc`, acyclic call graph, and GPU-legal types; computes exact `std140` / `std430` field offsets, array strides, and padding.
5. **Whole-Program Reachability Tree-Shaker:** Computes reachable functions/globals from entry points (`main`, `@export`s, tests, shaders) and strips dead items before codegen.

---

## 4. Execution Backends & Shared Trap ABI

| Backend | Role | Key Properties |
| :--- | :--- | :--- |
| **`slime-vm`** | Semantic reference oracle | Runs tests, comptime, deterministic replay, SoA tables with generation-exhaustion retirement, canonical `@world` snapshots, optional write tracing, and pluggable capability providers (`Replay`, `Gpu.Null`) |
| **`slime-cranelift`** | Fast live hot-swap | Native x86-64 JIT via `cranelift 0.139` with indirect `DispatchTable`, transactional verify + atomic swap (`~2.3–4.2 ms` median), isolated `src/trampoline.rs` `unsafe` boundary |
| **`slime-llvm`** | Release native & `wasm32` | Emits LLVM 18 opaque-pointer IR (`target triple`, inline IEEE-754 `FMin`/`FMax` with zero libm, overflow-guarded bump allocator, pure-IR memcpy/memmove, compact 4 B unit enums), compiled via `clang -O3` / `wasm32-unknown-unknown -O3 -nostdlib` + `wasm-opt -Oz` |
| **`slime-gpu`** | Unified GPU shaders | Lowering into Naga 24 IR → `naga::valid::Validator` (`ValidationFlags::all()`) → WGSL / SPIR-V / MSL / HLSL + JSON `BindingManifest` with SoA column pruning |

All backends share the exact numeric trap ABI (`0=OK`, `1=OVERFLOW`, `2=DIV_ZERO`, `3=BOUNDS`, `4=GENERATION`, `5=PANIC`, `6=ASSERT`, `7=OOM`, `8=UNREACHABLE`, `9=EXCLUSIVITY`, `10=ALIGNMENT`) defined in `runtime/slime-rt-c/slime_rt.h` and `runtime/slime-rt-web/slime_host.mjs`.

---

## 5. Verification Strategy

1. **4-Way Differential Oracle:** Semantics tests execute identically across `slime-vm`, `slime-cranelift` JIT, native LLVM (`-O3`), and freestanding `wasm32` (Node.js), asserting bit-identical outputs and matching `TrapCode`s (**1,000/1,000** generated valid programs VM == native `-O3`).
2. **Adversarial Parser & Formatter Checks:** All 5 `examples/*.slime`, 5 `std/*.slime`, and 3 `apps/*/*.slime` parse with zero diagnostics and round-trip idempotently through `format_module`; **10,000-input** adversarial token-soup fuzzing confirms zero panics/hangs.
3. **Ownership, Exclusivity, Table & Sanitizer Checks:** Negative fuzz (**200/200** rejected) plus ASan+UBSan native runs across `slime-replay`, `slime-rt-c`, and `slime-rt-native`.
4. **Naga Shader Validation Gate:** Every `@gpu` module passes `naga::valid::Validator` (`ValidationFlags::all()`) + WGSL round-trip re-validation before backend emission.
5. **Unified CI Ratchet (`./tools/ci.sh`):** 8 gates verifying toolchain, all 16 crates (`105/105` tests + `clippy --all-targets -- -D warnings`), web/C/native runtimes, and VS Code extension grammar/client checks.
