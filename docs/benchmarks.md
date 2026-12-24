# Slime v0.1 — Verified Measurements, Benchmarks & Known Limitations

Every figure below comes directly from running the Slime v0.1 reference compiler, runtime hosts, and `./tools/ci.sh` (8/8 gates) on Linux x86-64 (Ubuntu 24.04, `rustc 1.100.0`, `clang`/`lld`/`wasm-ld`/`llvm 18.1.3`, `binaryen wasm-opt 108`, `wabt 1.0.34`, `node v22.23.5`, `python3 3.12.16`). No speculative or projected numbers are listed as measured results.

---

## 1. Freestanding WebAssembly & Bundle Sizes (`-Oz`, Zero Libc)

Measured via `slime-interop` (`parse_wasm_size`, pure-Rust `miniz_oxide` level-9 gzip) and `tools/bundle_web.mjs`:

| Artifact | Raw `.wasm` | Gzip `.wasm` | Additional Output | `@budget` Status |
| :--- | ---: | ---: | :--- | :--- |
| `fib.wasm` (differential MIR kernel) | 146 B | — | — | `< 15 KB` |
| `energy_lib.wasm` (compiled `.slime` lib) | 154 B | 153 B | — | PASS |
| `add_mul.wasm` (0 imports, 1 func 71 B) | 199 B | — | — | `< 15 KB` |
| `vec_kernel.wasm` (vector math kernel) | 254 B | — | — | `< 15 KB` |
| `apps/slime_asteroids/main.slime` (`--target web --emit-shaders --bundle-html`) | 534 B | 344 B | `main.html` **48,792 B**, WGSL 1,837 B, SPIR-V 4,160 B, MSL 3,067 B, HLSL 3,186 B | PASS (`<= 1024 KiB`) |
| `calc_e2e.wasm` (structs, enums, `Result`, loops) | 574 B | 403 B | — | `< 15 KB` |
| `particles_e2e.wasm` (SoA `table<T>` + `retain_mut` closure) | 1,149 B | — | — | `< 15 KB` |
| `examples/05_web_physics_lib.slime` (`--lib --target web`) | 1,749 B | 971 B | `.d.ts` 2,696 B + `.mjs` 11,287 B (`code` 1,396 B) | PASS (`0.95 KiB <= 32 KiB`) |
| `apps/slime_synth/main.slime` (`--target web --emit-shaders --bundle-html`) | 1,807 B | 1,061 B | `main.html` **49,990 B**, WGSL 1,639 B, SPIR-V 3,964 B, MSL 2,869 B, HLSL 2,880 B | PASS (`<= 1024 KiB`) |
| `particle_soa.wasm` (full SoA table + alloc + `retain_mut` + `pair_mut`) | 2,665 B | — | — | `< 15 KB` |
| `apps/slime_physics_widget/lib.slime` (`--lib --target web`) | 3,056 B | 1,558 B | `.d.ts` 3,051 B + `.mjs` 13,694 B (`code` 2,712 B) | PASS (`1.52 KiB <= 50 KiB`) |

Web/Native runtime footprints:
- `runtime/slime-rt-web/slime_app.mjs` (WebGPU + Canvas2D fallback + `.tape` scrubber + telemetry): **17,117 B** raw / **5,907 B** gzip (target `<20 KiB` / `<7 KiB`).
- `runtime/slime-rt-c/slime_rt.c` (`-DSLIME_FREESTANDING -ffreestanding` `.o`): **574–672 B** `.text`, **0 B** `.data`, **8 B** `.bss`, zero undefined symbols.
- `runtime/slime-rt-native/slime_native_host.c` (`.o`, no `-lm`): **6,564 B** `.text`, **0 B** `.data`, **0 B** `.bss`.
- Standalone native C-ABI test binary (`clang -O3`): **~16–17 KB**.

---

## 2. Shader Validation & SoA Column Pruning (`slime-gpu`)

Powered by `naga 24.0` with `ValidationFlags::all()` and WGSL round-trip re-validation:
- Verified emission across **all 4 backends**: **WGSL**, **SPIR-V** (`0x07230203`), **MSL**, and **HLSL**.
- Verified on `examples/02_particle_arena.slime` (`slime inspect draw`: WGSL **2,179 B**, SPIR-V **1,223 words**, MSL **3,502 B**, HLSL **3,594 B**), `apps/slime_asteroids/main.slime`, and `apps/slime_synth/main.slime`.
- Example zero-copy SoA column pruning (`Particle` in `02_particle_arena.slime`, 100,000 rows): `vel` (8 B) is unused in `particle_vert` and pruned automatically — active vertex row stride **28 B** (`pos` 8 B + `life` 4 B + `color` 16 B = **2.80 MB** logical upload per 100k instances).
- `std140` / `std430` layout parity verified for `vec3` (16 B align / 12 B size), `mat2` (`std430`: 16 B, `std140`: 32 B classic GLSL rounding), `mat3` (48 B), `mat4` (64 B), and `vec3+f32` (16 B) vs `f32+vec3` (32 B).

---

## 3. Iteration & Live Hot-Swap Latency

Measured in **unoptimized debug builds** (target `<20 ms` warm swap, `<30 ms` warm LSP edit):
- **`slime-cranelift` warm single-function hot-swap (`n=10`, transactional verify + recompile + atomic `DispatchTable::store`):**
  - Across CI runs (`13/13` tests): **~2.3–4.2 ms median** (latest recorded run: min **2.85 ms**, median **4.16 ms**, max **7.30 ms** — well under `<20 ms`).
- **`slime-db` / `slime-lsp` warm incremental edit on `examples/02_particle_arena.slime`:** verified under **<30 ms** (comment/whitespace edits skip `slime-check` completely while refreshing shifted spans).

---

## 4. Soundness, Fuzzing & CI Verification Evidence

*(Fuzzing provides empirical evidence and counterexamples—never a formal proof of soundness.)*

- **Unified CI (`./tools/ci.sh`):** **8/8 gates passed, 0 failed** — toolchain checks, **105/105** Rust workspace tests across all **16 crates**, `cargo clippy --workspace --all-targets -- -D warnings` (exit 0, 0 manifest warnings), `slime-rt-web`, `slime-rt-c`, `slime-rt-native`, and `tools/validate_editor.mjs`.
- **Differential Oracle (VM == Cranelift JIT == LLVM Native `-O3` == LLVM Freestanding `wasm32`):**
  - `slime-replay` deterministic fuzzer: **1,000 / 1,000** randomly generated valid MIR programs match bit-identically between `slime-vm` and `slime-llvm` native `-O3` (**872 OK**, **128 exact `TrapCode` matches**).
  - `slime-replay` negative fuzzer: **200 / 200** invalid MIR programs rejected with expected codes (`E_USE_AFTER_MOVE`, `E_ALIAS_CONFLICT`, `E_ALLOC_IN_NO_ALLOC`, `E_GPU_RECURSION`, `E_TYPE_MISMATCH`).
  - `slime-cranelift`: **13 / 13** tests green (incl. `TableTryInsert` `@no_alloc`, recursive table drop/move, trap span preservation, live hot-swap + rollback).
  - `slime-llvm`: **11 / 11** tests green (incl. nested enums, `fminf`/`fmaxf` zero-libm inline IR, `Slice` len/bounds, `>4 GiB` `wasm32` allocator overflow guards).
- **Sanitizer Checks (ASan + UBSan):**
  - Native 200-row SoA table insert/grow/`retain_mut` + checked math passed under `clang -O1 -g -fsanitize=address,undefined -fno-omit-frame-pointer` with zero findings.
  - `runtime/slime-rt-c/test_slime_rt.c` and `runtime/slime-rt-native/test_native_host.c` pass under `clang`, `gcc`, `clang++ -std=c++17` header checks, and ASan+UBSan (`fb_hash=0x39223324318c9bd6`, `audio_hash=0xb11cb3d1a1049a7a`, zero leaked bytes).
- **Parser Adversarial Fuzzing (`slime-syntax`):**
  - **2,500-input** token-soup fuzz test inside CI suite + independent **10,000-input** adversarial token-soup fuzz run completed in `<1 s` with **zero panics and zero hangs**.
- **Standard Library, Examples, Flagship Apps & Replay CLI:**
  - `std/{math,color,ui,audio,physics2d}.slime` (**5/5** parse, format round-trip, and type-check cleanly).
  - `examples/01..05*.slime` and `apps/*/*.slime` (**8/8** parse, format round-trip, type-check, and lower to verified MIR).
  - Live `target/debug/slime test`: **8/8 files, 23/23 tests passed, 0 failed, 0 skipped** — `examples/01_hello_math.slime` (3/3), `examples/02_particle_arena.slime` (1/1), `examples/03_audio_synth.slime` (3/3), `examples/04_landing_flight.slime` (5/5 live Replay tests), `examples/05_web_physics_lib.slime` (2/2), `apps/slime_asteroids/main.slime` (3/3), `apps/slime_synth/main.slime` (3/3), `apps/slime_physics_widget/lib.slime` (3/3).
  - `slime-cli` E2E (**5/5** passed): verifies all 15 commands including `slime replay --tick 12` (`h=114, v=16`) → `slime branch --after 12 --observe speed` (tick `13`, `transition_tick: 12`, `16` vs `14`, write trace) → `slime compare` → `slime keep` → `slime check` → `slime test` on the generated test file, plus empty-tape/UTF-8/finite-int/`cand_params` guards.
  - VS Code extension (`editors/vscode-slime/`): validated via `tools/validate_editor.mjs` (**43** regexes, **34/34** spec keywords, `extension.js` syntax OK, atomic operator precedence).

---

## 5. Honest Known v0.1 Limitations

- **Native windowing / live `wgpu` runtime:** The native host (`runtime/slime-rt-native/`) currently uses a deterministic headless software rasterizer (`.ppm`/`.png`) and PCM `.wav` writer; a live `wgpu` native window host is post-v0.1. Browser rendering uses `runtime/slime-rt-web/slime_app.mjs` (WebGPU with Canvas 2D fallback).
- **`slime-llvm` `Type::Slice` representation:** `emit.rs` emits `Type::Slice` as `{ ptr, i32 }` (matching `slime-interop`'s `wasm32` `SlimeSlice_*` ABI), while on 64-bit native `llvm_type_size_align` reserves `(16, 8)` and `slime-cranelift` uses `{ ptr, i64 }` — safe internally, flagged for exact alignment before passing slice-bearing structs across external 64-bit C host boundaries.
- **`slime-check` incremental granularity:** `SlimeDb` skips `slime-check` entirely on exact or whitespace/comment-only edits and computes exact `reused_callers` / `affected_tests` from `sig_hash` vs `body_hash`, while full per-definition partial re-typechecking inside `slime-check` is planned for Phase 4.
- **`slime bench` & `slime inspect layout`:** Documented in the broader roadmap (`docs/spec/05-interop-and-budgets.md`) and not yet implemented in the v0.1 `slime` binary (15 commands shipped).
- **No package registry, multi-threaded job scheduler, or rollback networking protocol:** v0.1 ships the local compiler, deterministic single-threaded replay/branch/compare core, and drop-in library emitters; GGPO-style multiplayer sync, package distribution, and self-hosting remain post-v0.1 roadmap items.
- **Hardware scope of measurements:** All latencies and sizes above were recorded on a single Linux x86-64 dev container (debug builds for Rust compiler/JIT timings; `-O3`/`-Oz` for LLVM native/WASM artifacts). GPU shader timings (`frame_ms`) have not yet been benchmarked on physical Vulkan/Metal/DX12/WebGPU hardware.
