# Slime Specification — 05 · Interop, Packages, Cartridges, Budgets, and CLI (compiler 0.0.10)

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

A record that owns a `columns<T>` field crosses the C boundary as an opaque owner, just like a record owning a `table<T>`. Initialize its generated C storage to zero, pass its address to exported functions and call the generated destructor exactly once. Never copy the owner or depend on the physical arrangement of its private arrays. A borrowed projection such as `columns<T, position>` cannot be exported as an owner.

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

### Foreign Imports (`extern "c"`), `slime bind` & `links = [...]`
- Slime source has no `unsafe` blocks. Audited host adapters live in packages with `trusted = true` and optional `[package] links = ["z", "sqlite3"]` (`E0221` rejects `links` or trusted deps unless `trusted = true` / `--allow-trusted`).
- **`slime bind <header.h> --out DIR [--name N] [--link L | --lib L]`** emits safe Slime wrappers from C11 headers (`@linear` handles with `as_ptr(self)`, `replace_raw(mut self, ...)`, `close(take self)`), `trusted = true`, and `links = ["<L>"]`. Any `MutPtr<T>` FFI call taints `.slimerun` replay fidelity to `BoundaryTainted`.
- `slime build --target native` forwards `-l<lib>` for trusted `links`; `slime run`/`test` preload dynamic libraries (`lib<name>.dylib`/`.so`/`.dll`) for VM & Cranelift `dlopen`/`dlsym` execution alongside LLVM `extern "c"` codegen.

### Ed25519 Package Trust Cards & Runtime Libraries
- **`slime add <source> [--path DIR] [--rev REV | --registry DIR] [--pubkey HEX] [--cap C]... [--allow-trusted]`** verifies Ed25519 signatures and prints a **Trust Card** summarizing declared capabilities, `trusted`, and transitive `links`. **`slime publish [<pkg>] --dry-run [--baseline OLD]`** runs pre-publish checks and semver diffs; **`slime audit [<file|pkg>]`** reports trusted FFI boundaries and declared `links`. Capability-sandboxed packages shipping under `packages/` are enumerated automatically in [`docs/spec/generated/stdlib-and-packages.md`](generated/stdlib-and-packages.md).
- Joined workspace runtime crates (`slime-io`, `slime-tasks`, `slime-net` w/ OpenSSL 4.1.1 TLS 1.3 + HTTP/1.1 + HTTP/2 + WS + `SRPC`, `slime-store` CRC32C WAL/CoW + PGv3 SCRAM + SQLite3, and `slime-app` shell/render/hot-reload) power the pure-Slime `apps/order_service/`, `apps/slime_shop/`, and `< 15 MiB` offline installers (`tools/dist/`).

---

## 4. Target-CPU Tuning, SROA & Incremental Hot-Swap

- `--target-cpu <generic|x86-64-v3|apple-m1|native>` tunes native LLVM codegen (recorded in build manifests); `--simd128` / `--no-simd128` controls WebAssembly SIMD.
- Local non-exported `Result`/`Option`/small enums undergo register-pair scalar replacement (SROA) while keeping ABI representations exact at `@export` boundaries.
- Canonical `0..slice.len()` induction variables drive LLVM `ScalarEvolution` bounds-check elision without weakening entry-path traps.
- `slime dev` provides three explicit modes: **Continue** (Cranelift/Naga live swap, last good build retained on error), **Branch** (fork from tick `t`), and **Replay** (strict schema upgrades for defaulted adds/removals/reorders; fast `.tape` replay for renames/type edits, never positional heuristics).
- **Verified JIT (`--jit-verify`):** `slime test --backend jit --jit-verify` and `slime run --backend jit --jit-verify` (or `SLIME_JIT_VERIFY=1`) enable Cranelift shadow-bounds, alignment, init, and active-epoch checks inside emitted machine pages.

---

## 5. CLI Surface

The authoritative CLI subcommand and MCP tool catalog is generated from `crates/slime-cli/src/commands/*/mod.rs` in [`docs/spec/generated/cli-and-mcp.md`](generated/cli-and-mcp.md). Run `slime --help` or `slime <command> --help` for exact per-command options. Key command workflows:

```text
slime vendor <pkg> --into <client>                 Install pinned package offline
slime add <source> [--path D] [--rev R|--registry D] [--pubkey H] [--cap C]... [--allow-trusted] [--json]
slime publish [<pkg>] --dry-run [--baseline OLD] [--json]
slime audit [<file|pkg>] [--json]                  Audit trusted FFI, links & replay fidelity
slime bind <header.h> --out DIR [--name N] [--link L|--lib L] [--json]
slime new <name> [--template app|game|lib]         Scaffold project
slime map [--sig] [--path DIR] [glob] [--json]     List packages, items, and signatures
slime context <sym|file:line> [--tokens N] [--path DIR|FILE] [--json]
slime guide [--section TOPIC] [--list] [--json]    Embedded Slime Agent Guide (SKILL.md)
slime explain <E0xxx|E_*|topic|--list> [--json]    Offline error & topic guide
slime explain codegen <file|pkg> --fn NAME [--target native|web|gpu] [--opt ...] [--json]
slime fix <file|pkg> [--plan] [--edition 0.4|0.5] [--json]
slime check <file|pkg> [--locked] [--offline] [--watch] [--json]
slime check <file|pkg> --watch --json --stdin      One initial check, then one per check line
slime upgrade-diff <path|OLD NEW> [--baseline OLD.wasm|--consumer DIR --repin] [--json]
slime fmt <file|dir|slime.toml> [--check] [--json]
slime run <file|pkg> [--fn F] [--arg T:V] [--backend vm|jit|native] [--jit-verify]
          [--save-run [PATH]] [--no-record] [--json]
slime test <file|pkg> [--filter PAT] [--backend vm|jit] [--jit-verify] [--gpu-oracle]
           [--fuzz-cases N] [--seed S] [--locked] [--offline] [--save-run [PATH]] [--no-record] [--json]
slime build <file|pkg> [--target native|web|web-worklet|clap|c|swift|rust|windows-x86_64-msvc]
            [--lib] [--window] [--release|--dev] [--record] [--debug] [--opt size|speed]
            [--target-cpu ...] [--simd128|--no-simd128] [--host-allocator] [--locked] [--offline]
            [--emit-iface] [--out DIR] [--emit-llvm] [--emit-shaders] [--bundle-html]
            [--budget-bytes N] [--gzip-budget-bytes N] [--json]
slime size <bin> [--ledger] [--diff OLD] [--why --source FILE --target native|web] [--json]
slime inspect layout <file|pkg> --type NAME [--target native|web] [--json]
slime inspect draw <file> [--json]
slime gpu cost <file|pkg> [--json]                 Estimate GPU pass costs & bottlenecks
slime query <file|pkg> <kind|explain-allocation> [--fn NAME] [--offset N] [--json]
slime dev <file> [--fn F] [--once|--watch] [--max-reloads N] [--json]
slime open <file.slimerun> [--json]                Inspect .slimerun timeline summary
slime query <file.slimerun> <events|tasks|value|last-write> [--at STEP|crash] [--target SPEC] [--json]
slime dap [<file.slimerun>]                        Content-Length stdio DAP server
slime prove <file.slimerun> [--source FILE] [--original FILE] [--expect T:V] [--continue sim] [--sims N] [--json]
slime keep <file.slimerun> --name NAME --source FILE --expect T:V [--original FILE] [--out FILE] [--json]
slime replay|branch|compare|keep ...               .tape replay/diff & regression export
slime keep --replay <token> [--file PATH] [--name NAME] [--out OUT.slime | --stdout]
slime mcp                                          stdio JSON-RPC 2.0 MCP server (see generated/cli-and-mcp.md)
slime lsp                                          LSP 3.17 server with code lenses
```

---

## 6. Durable Foreign Boundary ABI v1 (`slime_abi_v1.h`)

The versioned C11/C++17 boundary contract lives in `runtime/slime-rt-abi/slime_abi_v1.h` (`slime_abi_v1.c` is freestanding-safe with `-DSLIME_FREESTANDING` and zero process-global mutable state) and is emitted with compile-time `sizeof`/`alignof`/`offsetof` assertions by `crates/slime-interop` (`emit_c_header`, `emit_slime_c_header`, `emit_cpp_header`).

- **Versioning & incompatibility rejection:** `SLIME_ABI_VERSION_MAJOR = 1`, `MINOR = 0`, `PATCH = 0` (`SLIME_ABI_VERSION_PACK`). Every generated header defines `SLIME_ABI_VERSION`, `SLIME_<MOD>_ABI_VERSION`, `SLIME_<MOD>_ABI_DIGEST`, and `SLIME_<MOD>_PTR_BYTES`. `slime_abi_header_check` rejects smaller `struct_size`, major mismatch, older minor than required, pointer-width mismatch, and digest mismatch; `slime_interop::check_abi_compatibility` rejects changed struct layouts/fields/offsets, enum tags/payloads, handle destructors, slice mutability, callback flags, and dropped `@no_alloc` guarantees.
- **Native layout privacy:** Records that are `@world` or own `table<T>`/`columns<T>` cross the native C boundary strictly as opaque aligned storage (`opaque[N]`), never exposing internal field arrangement. Only explicitly exported value types expose C struct layouts.
- **Slices & strings:** `SlimeStr` (`const char *ptr; size_t len;`) and `SlimeSlice_*` / `SlimeMutSlice_*` are borrowed views (not guaranteed NUL-terminated; embedded NUL permitted; empty `{ NULL, 0 }` or aligned dangling pointer allowed). `slime_slice_validate` rejects `NULL` with `len > 0`, non-power-of-two alignment, misaligned pointers, `len * elem_size` overflow, and lengths exceeding `PTRDIFF_MAX`. `slime_str_validate` additionally enforces strict RFC 3629 UTF-8.
- **Errors & panic containment:** `SlimeAbiStatus` (`0..=18`) and `SlimeAbiError` (`code`, `trap_code`, `domain`, `required_len`, `message`) carry failures across `extern "C"` without unwinding. In hosted mode `slime_abi_catch` isolates `slime_abi_raise` using a thread-local frame stack (`setjmp`/`longjmp`); freestanding mode traps directly. C++17 companion headers provide `SLIME_CPP_BOUNDARY_BEGIN`/`END` to catch `...` and return `SLIME_ABI_ERR_PANIC`.
- **Opaque handles & teardown:** `SlimeOpaqueHandle` (`id`, `generation`, `type_tag`) starts at generation `1` and retires slots at `UINT32_MAX` to prevent ABA reuse. `slime_handle_borrow` and `slime_handle_destroy` reject stale generations, zero handles, and mismatched type tags; destructors run at most once, and `slime_handle_table_destroy` drains all remaining live handles once.
- **Callbacks & async completion:** `SlimeCallback` carries `fn`, `user_data`, optional `drop_ctx`, and flags (`SLIME_CB_FLAG_THREAD_SAFE`, `SLIME_CB_FLAG_REENTRANT_ALLOWED`). `slime_callback_drop` runs `drop_ctx` at most once. `SlimeAsyncCompletion` uses atomic state transitions (`PENDING -> COMPLETING -> DONE`) with `uint32_t` layout identical across C11 and C++17 so `on_complete` and `drop_ctx` execute at most once even under concurrent fire/cancel races.
- **Caller-owned buffers & allocator provenance:** `SlimeCallerBuffer` writes all-or-nothing and reports `required_len` on `SLIME_ABI_ERR_BUFFER_TOO_SMALL`. `SlimeOwnedBuffer` records `SlimeAllocProvenance` (`owner_id`, `vtable`, `ctx`); `slime_owned_buf_free` enforces exact-owner single free (`SLIME_ABI_ERR_ALLOC_MISMATCH` on cross-allocator free, `SLIME_ABI_ERR_DOUBLE_FREE` on repeat free). Zero-sized allocations return an aligned sentinel without backing heap calls.
- **Threading & aliasing:** Functions are thread-safe across distinct table/buffer/arena instances; callers must serialize shared mutable instances and satisfy exclusivity on `SlimeMutSlice_*` inputs.
- **C/C++ header binding (`slime bind`) & P07 multi-ecosystem surfaces:** `slime bind` resolves anonymous `typedef struct`/`union` definitions, respects target `long` width (ILP32/LLP64/LP64), emits union variant metadata, variadic fixed-parameter diagnostics, and proposed ownership notes, evaluates chained integer macro expressions (up to 16 passes), and supports umbrella sibling-header inclusion (`--umbrella`, or automatic same-directory expansion when an umbrella header has zero own functions, e.g. `SDL3/SDL.h` and macOS `stdio.h`) without leaking subdirectory headers.
- **P07 debug ownership checking & C sandbox (`runtime/slime-rt-abi/`):** `slime_ownership_debug.{h,c}` provides an instance-owned, freestanding-safe ownership checker validating `owned_ret`, `owned_out_transfer`, `owned_consumed`, `borrowed_in`, `borrowed_out_or_mut`, and `callback_borrowed` annotations plus thread affinity and leak counts at teardown (`emit_ownership_debug_shim`). `slime_sandbox.{h,c}` isolates risky C library calls in a POSIX child process over an `AF_UNIX` `SOCK_STREAM` socketpair with `RLIMIT_AS`/`RLIMIT_CPU`/`RLIMIT_NOFILE`/`RLIMIT_CORE=0`, bounded frames, timeout/cancellation, and crash containment (`emit_sandbox_shim`).
- **P07 multi-ecosystem emitters & conformance (`crates/slime-interop/`):** Generates typed surfaces and one-command package scaffolds (`emit_ecosystem_package`) for Node/TypeScript (with `FinalizationRegistry`, external `AbortSignal`, `retainBuffer` memory-growth epoch checks, `_CallbackTable`, `checkThreadAffinity`, and ABI v1 envelopes), Swift (`SlimeCancelToken`, `SlimeRetainedBuffer`, `SlimeThreadAffinity`, callback/completion envelopes), C++17/20 (`MutSliceView`, `std::vector`/`std::string_view`/`std::span` zero-copy adapters, `CancelToken`, `RetainedBuffer`, `ThreadAffinityGuard`, plus `bind_cpp_header`), Python 3.11+ (`ctypes` zero-copy buffer protocol, `weakref.finalize`, callback registry), Kotlin/JVM + zero-copy JNI (`GetDirectBufferAddress`, `Cleaner`), C#/.NET (`Span`/`fixed` zero-copy pinning, `IDisposable` + finalizer), Go cgo (`unsafe.SliceData` zero-copy, `context.Context` cancel, `runtime.SetFinalizer`), and versioned WebAssembly Component Interface (`.wit`), all sharing `conformance.rs` vectors (`1,000,000`-element zero-copy checksum, streaming FNV-1a decoder, buffer scale/sum, cancel-during-callback, finalization-once, and memory-growth epoch). Bundling a standalone C compiler, replacing files in three large open C++ repositories, `kotlinc` compiler execution, and Windows x86-64 host verification remain disclosed open items.
