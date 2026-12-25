# Slime Specification — 05 · Interop, Engine Cartridges, Budgets, and CLI (v0.4)

Slime compiles one locked `.slime` package into sub-megabyte standalone apps and zero-glue multi-host **Engine Cartridges** with deterministic byte attribution.

---

## 1. Size Targets & Reproducibility

| Artifact Class | Decimal Target | Notes |
| :--- | :--- | :--- |
| Core compute/parser/DSP `.wasm` cartridge | **`< 35,000 B`** raw | Freestanding `wasm32-unknown-unknown`, zero libc |
| Drop-in TypeScript + WASM library | **`< 50,000 B`** gzipped | `.wasm` + `.d.ts` + zero-dep `.mjs` loader |
| Standalone native or WebGPU/WASM app | **`< 1,000,000 B`** raw | Strictly decimal (`1 MB = 1,000,000 B`, distinct from `1,024 KiB`) |

Key mechanisms: whole-program MIR reachability shaking (removing unused functions, capabilities, stdlib, `forall`, `std.verify`, `@world`/`Tape`, and unused `print`/`println` helpers/imports), freestanding LLVM `wasm-ld` + bundled musl math bitcode (bit-identical SHA-256 `.wasm` across Linux x86-64 and macOS ARM64 with `--release --locked --offline`), static effect monomorphization, numeric trap codes (`0..=17`), and `--release` rejection of dev-only `Replay.*` calls (`E_RELEASE_DEV_CAP`). When used, `print`/`println` emit minimal POSIX `write(1, ...)` stack formatting on native or optional `env.__slime_print_str(ptr, len)` on `wasm32` (wired via `slime_host.mjs` `onPrint` / stdout / line-buffered `console.log`).

---

## 2. Budgets (`@budget`) & Glass-Box Inspection

```slime
@!budget(binary_kb <= 512)
@!budget(gzip_kb <= 48)

@export("step_body")
@no_alloc
pub fn step_body(pos: vec2, vel: vec2, dt: f32) -> vec2 {
    pos + vel * dt
}
```

- `@!budget(binary_kb <= N)` / `@!budget(gzip_kb <= N)` enforce KiB limits; `--budget-bytes N` / `--gzip-budget-bytes N` enforce strict decimal bytes.
- `slime size <bin> [--ledger] [--why --source FILE --target native|web] [--diff OLD]` reports raw/gzip bytes and 7-category attribution (`application`, `release_runtime`, `host_glue`, `private_dependency`, `asset`, `container_overhead`, `unassigned`, targeting `0 B` unassigned across WASM, ELF, Mach-O, and COFF).
- `slime inspect layout <file|pkg> --type NAME [--target native|web]` reports CPU/ABI/SoA/`std140`/`std430` offsets.
- `slime explain codegen <file|pkg> --fn NAME [--target native|web|gpu]` maps source lines → MIR blocks → surviving traps, allocations, SIMD vector width, emitted symbol bytes, and Naga shader bindings/pruned columns (surfaced live via `slime-lsp` code lenses).

---

## 3. Universal Engine Cartridges (`--lib --target <T>`)

Export ABI-safe functions with `@export` or `@export("symbol_name")` (`E0611` rejects non-ABI types):

```slime
@export("slime_physics_step")
@no_alloc
pub fn step_batch(mut pos: [vec2], vel: [vec2], dt: f32) {
    let n = min(pos.len(), vel.len())
    for i in 0usize..n {
        pos[i] = pos[i] + vel[i] * dt
    }
}
```

| Target (`--lib --target`) | Emitted Bundle |
| :--- | :--- |
| **`web`** | Stripped `.wasm` + `.wasm.sym` + `.d.ts`/`.d.mts` + zero-dep `.mjs` loader (auto-refreshes views on `memory.grow`) + `.wgsl` + `BindingManifest` (`--simd128\|--no-simd128`, `--bundle-html`) |
| **`web-worklet`** | Freestanding `wasm32` (`+simd128`) + zero-alloc `AudioWorkletProcessor` ES module + `SharedArrayBuffer` SPSC command ring (rejects non-`@no_alloc` entries) |
| **`clap`** | Single-file **CLAP 1.2** `.clap` DSP plugin bundle mapping `@params` to sample-accurate automation, state save/load, and optional `slime.hotswap` |
| **`c`** | Static `.a` + C11/C++17 `.h` with `_Static_assert` layout checks and `slime_free_*` ownership helpers |
| **`swift`** | `.xcframework` (`macos-arm64`, `ios-arm64`, `ios-arm64-simulator`) + `module.modulemap` + safe `.swift` wrapper (inline C-backed structs, `throws` on `Result`, Metal slot-safe pipeline descriptors) + `.msl` |
| **`rust`** | Static `.a` + safe Rust wrapper crate (`Cargo.toml`, `build.rs`, `src/lib.rs`) usable from `#![forbid(unsafe_code)]` callers |
| **`windows-x86_64-msvc`** | COFF `.obj`/`.lib` + `.h` + DXC-validated `.hlsl` |

ABI notes:
- `Result<T, E>` / `Option<T>` in WASM use `u32` tag at offset `0` (`Ok=0`, `Err=1`) and payload at offset `8`.
- In C headers, payload enums expose `Enum_Variant` integer constants and `int32_t tag`. Slices lower to `(const T* ptr, size_t len)` / `(T* ptr, size_t len)`.
- Multi-target `slime.lock` files (`targets = ["native", "web"]`) lock one source package revision across all web and native cartridge targets.

### Foreign Imports (`extern "c"`)
Slime source has no `unsafe` blocks. Audited host adapters declare `@no_alloc extern "c" fn name(...)`: disallowed inside `@gpu`, requires `@no_alloc` attestation when called from `@no_alloc`, and must sit behind a `capability` provider when used from `@step`.

---

## 4. Target-CPU Tuning, SROA & Incremental Hot-Swap

- `--target-cpu <generic|x86-64-v3|apple-m1|native>` tunes native LLVM codegen (recorded in build manifests); `--simd128` / `--no-simd128` controls WebAssembly SIMD.
- Local non-exported `Result`/`Option`/small enums undergo register-pair scalar replacement (SROA) while keeping ABI representations exact at `@export` boundaries.
- Canonical `0..slice.len()` induction variables drive LLVM `ScalarEvolution` bounds-check elision without weakening entry-path traps.
- `slime dev` provides three explicit modes: **Continue** (Cranelift/Naga live swap, last good build retained on error), **Branch** (fork from tick `t`), and **Replay** (strict schema upgrades for defaulted adds/removals/reorders; fast `.tape` replay for renames/type edits, never positional heuristics).
- **Verified JIT (`--jit-verify`):** `slime test --backend jit --jit-verify` and `slime run --backend jit --jit-verify` (or `SLIME_JIT_VERIFY=1`) enable Cranelift shadow-bounds, alignment, init, and active-epoch checks inside emitted machine pages.

---

## 5. Frozen v0.4 CLI Surface

```text
slime vendor <pkg> --into <client>                 Install pinned package offline
slime new <name> [--template app|game|lib]         Scaffold project
slime map [--sig] [--path DIR] [glob] [--json]     List packages, items, and signatures
slime explain <E0xxx|E_*|topic|--list> [--json]    Offline error & topic guide
slime explain codegen <file|pkg> --fn NAME         MIR, traps, allocs, SIMD, bytes, GPU
              [--target native|web|gpu] [--opt speed|size|none]
              [--target-cpu ...] [--simd128|--no-simd128] [--json]
slime check <file|pkg> [--locked] [--offline] [--json]
slime upgrade-diff <path> [--baseline OLD.wasm] [--json]
slime upgrade-diff OLD NEW [--consumer DIR]... [--repin] [--json]
slime fmt <file> [--check]
slime run <file> [--fn F] [--arg T:V] [--backend vm|jit|native] [--jit-verify] [--json]  # --json splits "stdout" and "result"
slime test <file|pkg> [--filter PAT] [--backend vm|jit] [--jit-verify]
           [--gpu-oracle] [--fuzz-cases N] [--seed S] [--locked] [--offline] [--json]
slime build <file|pkg> [--target native|web|web-worklet|clap|c|swift|rust|windows-x86_64-msvc]
            [--lib] [--window] [--release|--dev] [--debug] [--opt size|speed]
            [--target-cpu generic|x86-64-v3|apple-m1|native]
            [--simd128|--no-simd128] [--host-allocator] [--locked] [--offline]
            [--emit-iface] [--out DIR] [--emit-llvm] [--emit-shaders] [--bundle-html]
            [--budget-bytes N] [--gzip-budget-bytes N] [--json]
slime size <bin> [--ledger] [--diff OLD] [--why --source FILE --target native|web] [--json]
slime inspect layout <file|pkg> --type NAME [--target native|web] [--json]
slime inspect draw <file> [--json]
slime query <file|pkg> <kind|explain-allocation> [--fn NAME] [--offset N] [--json]
slime dev <file> [--fn F] [--once|--watch] [--max-reloads N] [--json]
slime replay|branch|compare|keep ...               .tape replay/diff & regression export
slime keep --replay <token> [--file PATH] [--name NAME] [--out OUT.slime | --stdout]
slime lsp                                          LSP 3.17 server with code lenses
```
