# Slime Compiler & Runtime Architecture

The compiler diagram, crate count, tool versions and timings below describe the v0.2 baseline. Today the workspace has 24 crates and uses LLVM 23. For v0.3, follow the [trust inventory](v0.3-trust-inventory.md), [editor cache](v0.3-incremental.md), [native slice ABI](v0.3-native-slice-abi.md), [WebAssembly memory](v0.3-wasm-memory.md) and [typed GPU resources](v0.3-gpu-resources.md). The [handoff](../HANDOFF.md) tracks changes since the last complete CI run.

The Slime v0.2 reference compiler is written in **Rust** across **17 clean workspace crates** (16 enforce `unsafe_code = "forbid"`; `slime-cranelift` enforces `unsafe_code = "deny"` and isolates its minimal JIT pointer-cast boundary strictly inside `src/trampoline.rs`). Heavy backend optimization and shader translation delegate to proven infrastructure: **LLVM 18** (native `-O3` + freestanding `wasm32`), **Cranelift 0.139** (`~0.5 ms` release / `~3–4 ms` debug live hot-swap with epoch-pinned safe-point lifetimes), and **Naga 24** (multi-platform GPU shaders).

---

## 1. Compilation Pipeline

```mermaid
flowchart TD
    SRC["Source (.slime / slime.toml)"] --> PKG["slime-pkg: Manifests, SHA-256 slime.lock, Cycle/Visibility Graph, .slime.iface.json"]
    SRC --> DIAG["slime-diagnostics: FileId, SourceMap, Human & JSON Renderer"]
    SRC --> SYN["slime-syntax: Lexer, Parser, AST, Formatter"]
    PKG --> DB["slime-db: Incremental sig/body & pub_iface_hash Query Engine + Overlays"]
    SYN --> DB
    DB --> LSP["slime-lsp: LSP 3.17 Stdio Server (Cross-Pkg Nav & Overlays)"]
    DB --> HIR["slime-hir: Two-Pass Name Resolution, Attrs, DefHash"]
    PKG --> HIR
    HIR --> CHK["slime-check: Types, Traits, Effects, Refinements, Exhaustiveness, Exclusivity"]
    CHK --> LOW["slime-lower: Source -> MIR, GPU IR, Interop ABI, AppDescriptor, BuildProfile"]

    LOW --> MIR["slime-mir: Typed CFG Mid-Level IR + Safety & Release Passes"]
    LOW --> GPU["slime-gpu: Naga 24 -> WGSL / SPIR-V / MSL / HLSL + SoA Manifest"]
    LOW --> INTEROP["slime-interop: .d.ts / .mjs / C11 .h + Decimal ByteLedger & SizeDiff"]

    MIR --> VM["slime-vm: Reference Oracle Interpreter"]
    MIR --> CL["slime-cranelift: Epoch-Pinned Live JIT Hot-Swap"]
    MIR --> LLVM["slime-llvm: LLVM 18 IR -> Native (-O3, byval >16B, AppAdapter) & wasm32 (-Oz)"]
    VM --> REP["slime-replay: Opt-In Tape, Run, Branch, Diff, Write-Trace & Minimize"]

    LLVM --> RTN["runtime/slime-rt-c, slime-rt-native & slime_window_x11 (-lX11)"]
    LLVM --> RTW["runtime/slime-rt-web (slime_host.mjs, slime_app_release.mjs, slime_app.mjs)"]
    GPU --> RTW
    CLI["slime-cli: Unified 15-Command `slime` Binary"] --> PKG
    CLI --> DB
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

## 2. Final 17-Crate Workspace Layout

```text
slime/
├── Cargo.toml                     # Unified 17-crate workspace (zero manifest warnings)
├── LICENSE                        # MIT license (workspace Cargo.toml: MIT OR Apache-2.0)
├── README.md                      # First-page 4-workflow overview, measured highlights & CLI table
├── docs/
│   ├── v0.2-report.md             # Honest Ticket 12 v0.2 engineering & measurement report
│   ├── architecture.md            # This document
│   ├── benchmarks.md              # Reproduced sizes, latencies, Rust comparison & limits
│   └── spec/                      # Language specifications and v0.3 changes (00..05)
├── crates/
│   ├── slime-diagnostics/         # Spans, O(log N) line/col lookup, human & JSON errors
│   ├── slime-syntax/              # Lexer, recursive-descent + Pratt parser, AST, formatter
│   ├── slime-hir/                 # Two-pass AST->HIR, attr validation, DefHash
│   ├── slime-check/               # Types, exhaustiveness, caps, refinements, exclusivity
│   ├── slime-lower/               # HIR -> verified MIR, GPU, Interop, AppDescriptor, BuildProfile
│   ├── slime-pkg/                 # Local workspaces, slime.toml, SHA-256 slime.lock, .slime.iface.json
│   ├── slime-mir/                 # Typed CFG MIR + safety/layout/release/tree-shake passes
│   ├── slime-vm/                  # Deterministic MIR interpreter (semantic oracle)
│   ├── slime-llvm/                # LLVM 18 IR (native -O3, byval, wasm32 -Oz, AppAdapterSpec)
│   ├── slime-cranelift/           # Cranelift 0.139 JIT + epoch-pinned live hot-swap
│   ├── slime-gpu/                 # Naga 24 -> WGSL/SPIR-V/MSL/HLSL + std140/430 + SoA manifest
│   ├── slime-interop/             # TS (.d.ts/.mjs), C11/C++17 (.h), ByteLedger & SizeDiff
│   ├── slime-replay/              # Opt-in Tape/Run/Branch/Diff/Minimize + ReplayCapabilityProvider
│   ├── slime-db/                  # Incremental sig/body & cross-pkg pub_iface_hash engine + overlays
│   ├── slime-lsp/                 # Zero-dep LSP 3.17 stdio server (workspace + cross-pkg nav)
│   ├── slime-stdlib/              # Embedded std/*.slime loader & verification suite (8 modules)
│   └── slime-cli/                 # Unified 15-command `slime` CLI binary
├── std/                           # math, color, ui, audio, physics2d, io, utf8, collections
├── packages/
│   └── order_policy/              # Shared local package (Section 6 policy, CSV parser, C/WASM ABI)
├── apps/
│   ├── slime_asteroids/           # Dual-target X11 native + WebGPU/Canvas2D game
│   ├── slime_synth/               # 48 kHz @no_alloc polyphonic DSP synth + waveform shader
│   ├── slime_physics_widget/      # Embeddable 2D N-body + spring physics WASM/C library
│   └── slime_importer/            # Multi-package CLI + C11/C++17/Web clients + 32-cfg failure matrix
├── bench/                         # Matched optimized Rust vs Slime CPU benchmark suite + results.json
├── examples/                      # 5 golden .slime examples (01..05)
├── runtime/
│   ├── slime-rt-c/                # Dual-mode hosted/freestanding C11 ABI shim (slime_rt.h/.c)
│   ├── slime-rt-native/           # Headless host (.ppm/.png/.wav) + live X11 window + app driver
│   └── slime-rt-web/              # slime_host.mjs, shipping slime_app_release.mjs, dev slime_app.mjs
├── editors/
│   └── vscode-slime/              # Zero-dep VS Code extension (TextMate + LSP client)
└── tools/
    ├── check_env.sh               # Host toolchain + ASan/UBSan + LLVM IR smoke check
    ├── bundle_web.mjs             # --release / --dev directory & single-file .html bundler
    ├── measure_native_ladder.sh   # 4-step live X11 native executable size ladder
    ├── validate_editor.mjs        # TextMate regex, 34-keyword parity & extension.js check
    └── ci.sh                      # Unified CI runner (19 standard gates)
```

---

## 3. Target-Specific ABI, Release Invariant & App Host Contract

- **Reconciled Slice ABI (Ticket 02):**
  - `Target::Native` (64-bit LP64, `LayoutRule::Abi`): `Slice` = **`{ ptr (8 B), len: i64/size_t (8 B) } = 16 B, align 8`**; aggregates `> 16 B` pass via System V AMD64 `ptr byval(<lty>) align(<al>)` in `slime-llvm`. Matches `slime-cranelift` (`NATIVE_SLICE_SIZE = 16`) and C11/C++17 `SlimeSlice_*` byte-for-byte.
  - `Target::Wasm32` (`LayoutRule::Wasm32Abi`): `Slice` = **`{ ptr (4 B), len: i32/uint32_t (4 B) } = 8 B, align 4`**.
- **Hard Release Invariant (Ticket 03 / §13):**
  - `BuildProfile::Release` across `slime-lower`, `slime-mir::release`, `slime-llvm`, and `tools/bundle_web.mjs` rejects any reachable dev-only `Replay.*` call (`E_RELEASE_DEV_CAP` / `E0590`) with the shortest call chain, omits all `test` blocks before reachability tree-shaking, and pairs with `runtime/slime-rt-web/slime_app_release.mjs` (zero `createTapeRecorder`, zero `FrameTelemetry`, zero scrub/timeline/dev HUD).
- **Single-Owner App Contract (Tickets 04 & 09):**
  - `slime-lower::app_descriptor` emits versioned `AppDescriptor` (`abi_version: 1`) validated against actual `WebAssembly.Module.exports`.
  - `slime-llvm::AppAdapterSpec` generates static 16-byte-aligned `@__slime_app_world` + `@__slime_render_buf` wrapping `init`/`step`/`dispose`/`render_pack`/zero-arg observers identically for `slime_app_release.mjs` (WebGPU / Canvas 2D) and `slime_app_x11_main.c` (`-lX11`).
- **Shared Trap ABI:**
  - All backends share exact numeric trap codes (`0=OK`, `1=OVERFLOW`, `2=DIV_ZERO`, `3=BOUNDS`, `4=GENERATION`, `5=PANIC`, `6=ASSERT`, `7=OOM`, `8=UNREACHABLE`, `9=EXCLUSIVITY`, `10=ALIGNMENT`) defined in `runtime/slime-rt-c/slime_rt.h` and `runtime/slime-rt-web/slime_host.mjs`.

---

## 4. Execution Backends

| Backend | Role | Key Properties |
| :--- | :--- | :--- |
| **`slime-vm`** | Semantic reference oracle | Runs tests, comptime, deterministic replay, SoA tables with generation-exhaustion retirement, canonical snapshots, optional write tracing, and pluggable capability providers (`Replay`, `Gpu.Null`) |
| **`slime-cranelift`** | Epoch-pinned live hot-swap | Native x86-64 JIT via `cranelift 0.139`, `Arc<CodeEpoch>` safe-point pinning keeping old RX pages alive until in-flight calls drain, indirect `DispatchTable`, transactional rollback, isolated `src/trampoline.rs` `unsafe` boundary |
| **`slime-llvm`** | Release native & `wasm32` | LLVM 18 opaque-pointer IR (`target triple`, inline IEEE-754 `FMin`/`FMax`, System V AMD64 `byval`, weak `nobuiltin` `wasm32` `@memset`/`@memcpy` shims when needed, overflow-guarded bump allocator, compact 4 B unit enums, `AppAdapterSpec`) |
| **`slime-gpu`** | Unified GPU shaders | Lowering into Naga 24 IR → `naga::valid::Validator` (`ValidationFlags::all()`) → WGSL / SPIR-V / MSL / HLSL + JSON `BindingManifest` with SoA column pruning |

---

## 5. Verification strategy

The [v0.3 CI runner](../tools/ci.sh) defines 19 standard gates. It exercises the toolchain, Rust workspace tests and strict Clippy, standard library, Lens clients, native workers, persistent service, Slimefall, owned index, streaming JSON, benchmark harness, two web gates, C, native runtime, X11, compiled importer matrix, editor and graph oracle. Standalone crates can add checks. [Candidate verification](v0.3-remaining.md#open-external-custody-human-study--hardware-gates) also requires independent and device evidence.

### Historical v0.2 coverage

1. **Host Toolchain Probe** (`tools/check_env.sh --verify`)
2. **Unified 17-Crate Workspace Tests** (`cargo test --workspace`)
3. **Strict Workspace Lint** (`cargo clippy --workspace --all-targets -- -D warnings`)
4. **Web Host & Bundler Suite** (`runtime/slime-rt-web/{self_test,test_app_bundle}.mjs`, checking `--release` zero-dev-code invariant, missing-export rejection, and real pixel divergence)
5. **C ABI Runtime Suite** (`runtime/slime-rt-c/`: `clang`, `gcc`, `clang++ -std=c++17`, freestanding, ASan+UBSan)
6. **Native Host & X11 Window Suite** (`runtime/slime-rt-native/`: `.ppm`/`.png`/`.wav`, ASan+UBSan, C++17 headers)
7. **Live X11 4-Step Size Ladder** (`tools/measure_native_ladder.sh` under `xvfb-run` + ASan+UBSan)
8. **32-Config Bounded-Failure & Lost-Reply Matrix** (`apps/slime_importer/clients/test_bounded_failures.mjs`)
9. **VS Code Extension Validator** (`tools/validate_editor.mjs`: 43 regexes, 34/34 spec keywords, `extension.js`)
10. **Differential, Fuzz & Incremental Equivalence:** 1,000/1,000 VM == native `-O3` fuzz, 200/200 negative fuzz, 10,000-input parser fuzz, and 25-step randomized multi-package warm == cold `SlimeDb` equivalence.
