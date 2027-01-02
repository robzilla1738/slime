# W03 Complete — Read-Only Non-View Captures & Automatic Runtime GPU Dispatch

- **Branch:** `v0.1.0/fix/helium-w03-complete` (base `8e17be57`, `origin/v0.1.0/fix/jan-progress`)
- **Author:** `helium-w03-forks`
- **Commits:**
  - `48d7654a` — `test(W03): add failing tests for non-view Vec/String/columns fork captures` (TDD red: 2 pass / 3 fail; also trims trailing blank line in `crates/slime-lower/tests/w03_forks_owned_columns_gpu.rs:632`)
  - `49738cbd` — `feat(W03): borrow read-only Vec/String/columns captures in parallel forks` (6 files, `+141/-18`)
  - `611443f8` — `feat(W03): dispatch eligible forks() kernels automatically on Metal GPU` (14 files, `+1695/-7`)
- **`runtime/` changes:** none (`git diff --stat 8e17be57..HEAD -- runtime/` empty; `FULL_RUNTIME_RATCHET_LINES = 46_397` untouched)
- **Workspace `unsafe_code = "forbid"`:** preserved (`crates/slime-vm/src/fork_gpu.rs` has zero `unsafe`)

## Machine & Tool Versions

- **OS:** macOS `27.3.1` (`26C91`), `arm64` (Apple M5 Max Metal 4)
- **Rust:** `rustc 1.100.1 (20ddd0171 2026-11-25)`
- **Clang/LLVM:** `Homebrew clang version 23.1.8`
- **Python:** `Python 3.15.3`
- **Node:** `v26.15.1`

## What Changed

### 1. Read-Only Non-View `Vec<T>` / `String` / `columns<T>` Captures (`49738cbd`)

- `crates/slime-lower/src/conc/forks.rs`: added `is_ro_buffer_capture` and `ro_columns_capture` (peeling `Type::Ref { mutable: false, inner }` for implicit-ref parameters). Read-only non-view `Vec<T>`, `String`, and `columns<T>` captures are auto-borrowed as immutable `Slice` / `ColumnsView` views in the caller immediately before `pack_locals_env`, keeping `reject_tables: true` strict with zero handle-table sharing or worker double-frees. GPU candidate lowering stays disabled when any `ro_view_caps` are present.
- `crates/slime-lower/src/conc/env.rs`: prevents synthesized immutable `Slice` / `ColumnsView` captures from inheriting `implicit_ref = true` from caller parameters.
- `crates/slime-lower/src/collections/storage.rs`, `crates/slime-lower/src/collections/methods.rs`: allows immutable `buffer_view` pass-through and `.len()` / `.is_empty()` lowering on borrowed `Type::Slice`.
- `crates/slime-lower/src/core/expr.rs`, `crates/slime-lower/src/core/expr_ops.rs`: lowers `cols[idx].field` on `Type::ColumnsView` by reconstructing `Type::Struct(sid)` from `Rvalue::ColumnsViewField` slices.
- Enclosing mutations of captured `Vec` / `String` / `columns` remain rejected (`E0421`).

### 2. Automatic Runtime Metal GPU Dispatch (`611443f8`)

- `crates/slime-mir/src/ops/module.rs`, `crates/slime-mir/src/lib.rs`: added `ForkGpuKernel` and `Module::fork_gpu_kernels` (empty by default, zero cost for ineligible programs). `kernel_fn` is `Option<FuncId>` so `tree_shake` preserves pre-compiled MSL metadata even when the unreferenced `__fork_gpu_*` MIR helper is shaken (`crates/slime-mir/src/passes/shake/remap.rs`).
- `crates/slime-cli/src/native_reuse.rs`: includes `fork_gpu_kernels` in the native reuse cache key hash.
- `crates/slime-lower/src/conc/forks.rs`: validates ABI-exact scalar/struct layouts (`U32`/`I32`/`F32`/`U64`/`I64`/`F64` and plain structs with `LayoutRule::Abi == LayoutRule::Std430`), compiles MSL via `slime_gpu::compile_gpu_module`, prepends `#pragma clang fp contract(off)\n` for `MTLMathModeSafe`, and records `ForkGpuKernel` keyed by `(map_leaf, merge)`.
- `crates/slime-vm/src/fork_gpu.rs`, `crates/slime-vm/src/conc/intrinsics.rs`, `crates/slime-vm/src/conc/tasks.rs`: zero-`unsafe` cached `NativeGpuDriver` dispatcher honoring:
  - `SLIME_FORKS_GPU=0|off|false` (CPU only),
  - `SLIME_FORKS_GPU=1|force|on|true` (fail closed if `SLIME_GPU_METAL` is missing/broken; no silent fallback),
  - unset / `auto` (Metal dispatch when `SLIME_GPU_METAL` is present and `len >= SLIME_FORKS_GPU_MIN`, default `1024`),
  - `SLIME_FORKS_GPU_TRACE=1` (stderr dispatch trace).
  - Encodes padded `Abi == Std430` structs via `compute_struct_layout` and writes results back into `Value::Table` (`BufferView`) or `Value::Array` in a single `mutate_target` pass.
- `crates/slime-cranelift/src/conc/scope.rs`: hooks `slime_vm::fork_gpu::try_dispatch_fork_gpu` into `rt_par_for_reduce`, copying output bytes directly into the output slice and releasing `par_handles` on both GPU success and forced-mode errors.
- `crates/slime-llvm/src/runtime/conc/fork_gpu.rs`, `crates/slime-llvm/src/runtime/conc.rs`, `crates/slime-llvm/src/runtime/conc/scope.rs`: emits **0 bytes** when `m.fork_gpu_kernels` is empty, on `wasm32`, or on Windows native targets. On POSIX native targets with eligible kernels, spawns `SLIME_GPU_METAL` via `pipe`/`fork`/`execl` stdio RPC (`MATH_MODE safe`, `COMPILE`, `ALLOC`, `WRITE`, `DISPATCH`, `READ`, `QUIT`), drains arbitrarily long `OK ` replies via `fgetc`, checks `access(rt, X_OK)` and integer multiplication bounds, uses `dprintf(2, ...)` for trace/error output, and routes forced-mode errors through `worker_failed` or `@__slime_trap(1)`. Zero `runtime/` changes or extra link libraries beyond libc.

## Commands & Verification Results

All builds ran with `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_INCREMENTAL=0`, `CARGO_BUILD_JOBS=2`, and `SLIME_GPU_METAL` pointing at a locally compiled `runtime/slime-rt-gpu/slime_gpu_metal`.

### Before (`48d7654a` TDD red)

- `w03_complete_captures_and_gpu`: 2 passed, 3 failed (`non_view_vec`, `non_view_string`, `non_view_columns`).

### Goal 1 (`49738cbd`)

- `helium_review_w03_forks`: **4/4 passed**
- `w03_complete_captures_and_gpu`: **5/5 passed** (VM, verified Cranelift JIT, LLVM native `-O0` ASan+UBSan and `-O3`, freestanding `wasm32` + `E0421` mutation rejection)
- `w03_forks_owned_columns_gpu`: **7/7 passed**

### Goal 2 & Full Fork Regression Suite (`611443f8`)

```sh
cargo test --locked --offline -p slime-lower --test w03_complete_captures_and_gpu --test w03_forks_owned_columns_gpu --test helium_review_w03_forks -- --nocapture
cargo check --locked --offline -p slime-cli
cargo test --locked --offline -p slime-lower --test forks_parallel --test fork_borrow --test fork_packed --test review_fork_offsets --test w03_forks_syntax
cargo clippy --locked --offline --no-deps -p slime-mir -p slime-vm -p slime-cranelift -p slime-llvm -p slime-lower --lib -- -D warnings
cargo clippy --locked --offline --no-deps -p slime-lower --test w03_complete_captures_and_gpu -- -D warnings
python3 -B docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

Results (exit 0 across all commands):

- `w03_complete_captures_and_gpu`: **6/6 passed** (`3.76s`)
  - Pure 2,048-world `Ball` physics `forks(w, 2048u64)` with scalar `bias: f32` capture lowers to exactly 1 `ForkGpuKernel`; ineligible `Vec` fork stays CPU-only.
  - `SLIME_FORKS_GPU=0`: CPU control matches reference FNV-1a hash bit-for-bit (`dispatch_count` delta `0`).
  - `SLIME_FORKS_GPU=auto SLIME_FORKS_GPU_MIN=4096`: threshold fallback runs on CPU with identical output (`dispatch_count` delta `0`).
  - `SLIME_FORKS_GPU=1 SLIME_GPU_METAL=/nonexistent/slime_gpu_metal`: fail-closed error on VM, Cranelift JIT (`[slime-forks-gpu] error: SLIME_GPU_METAL not found: /nonexistent/slime_gpu_metal`), and native LLVM (non-zero exit + `[slime-forks-gpu] error:`).
  - Live Apple M5 Max Metal 4 (`SLIME_FORKS_GPU=1 SLIME_FORKS_GPU_TRACE=1`):
    - **VM:** `[slime-forks-gpu] backend=metal entry=_fork_gpu_7_ count=2048 gpu_ns=Some(28875)` — bit-exact `u32` hash match, `alloc_count == free_count`, `dispatch_count` delta `+1`.
    - **Cranelift JIT:** `[slime-forks-gpu] backend=metal entry=_fork_gpu_7_ count=2048 gpu_ns=Some(29458)` — bit-exact `u32` hash match, `dispatch_count` delta `+1`.
    - **Native LLVM (`-O0` ASan+UBSan):** exactly 1 `[slime-forks-gpu] backend=metal` trace line on stderr, bit-exact stdout match (`{expected} 2047`), exit `0`.
- `w03_forks_owned_columns_gpu`: **7/7 passed** (`8.53s`)
- `helium_review_w03_forks`: **4/4 passed** (`4.14s`)
- `fork_borrow`: **2/2 passed** (`3.26s`)
- `fork_packed`: **1/1 passed** (`3.86s`)
- `forks_parallel`: **2/2 passed** (`3.59s`)
- `review_fork_offsets`: **2/2 passed** (`3.32s`)
- `w03_forks_syntax`: **2/2 passed** (`0.12s`)
- **Total:** **26/26 fork tests passed, 0 failed, 0 ignored.**
- `cargo check --locked --offline -p slime-cli`: **PASS** (`1m 48s`)
- Strict Clippy `-D warnings` (`slime-mir`, `slime-vm`, `slime-cranelift`, `slime-llvm`, `slime-lower` libs + `w03_complete_captures_and_gpu` test): **0 warnings, 0 errors**.
- `swarm.py verify --against origin/v0.1.0/integration`: **PASS** (`Nothing was dropped or reworded`).

## Bugs Caught & Fixed During Verification

1. `tree_shake` dropped `ForkGpuKernel` entries whenever the unreferenced `__fork_gpu_*` MIR stub was shaken (`crates/slime-mir/src/passes/shake/remap.rs`). Changed `ForkGpuKernel::kernel_fn` to `Option<FuncId>` so pre-compiled MSL metadata survives shaking when `map_leaf`, `merge`, and `env_struct` survive.
2. Hand-counted LLVM IR string lengths and one PHI predecessor (`%find_nl_step` -> `%chk_nul`) in `crates/slime-llvm/src/runtime/conc/fork_gpu.rs`. Switched to `emit_cstr` helper and fixed the predecessor.
3. VM writeback initially called `write_ref_simple` (which rejects `RefStep::Index`) and then assumed `Value::Array`. Updated `crates/slime-vm/src/conc/tasks.rs` to decode once and write `Value::Table` (`BufferView`) or `Value::Array` in a single `mutate_target` pass.
4. `value_to_abi_bytes` now respects `compute_struct_layout(..., LayoutRule::Abi)` field offsets so padded `Abi == Std430` structs encode cleanly.
5. Removed `let _ = res;` in `crates/slime-vm/src/conc/intrinsics.rs` flagged by `clippy::let_unit_value`.

## Honest Open Items

- **Native LLVM RPC caching:** the POSIX LLVM IR helper spawns a fresh `slime_gpu_metal` subprocess per dispatched `forks(...)` call (sufficient for correctness and zero `runtime/` changes; can switch to G08's in-process `libslime_gpu_metal.dylib` once G08 lands on `jan-progress` to eliminate per-call spawn overhead).
- **Non-Metal GPU backends & Windows native auto-dispatch:** Vulkan/D3D12 runtime auto-dispatch and Windows native LLVM process spawning are not yet wired (Windows native LLVM cleanly emits 0 bytes of `fork_gpu` IR and runs deterministic CPU `slime_par_for_reduce`).
- **Metal 4 subnormal FTZ:** Apple Silicon still flushes subnormal `f32` multiply results to zero under `MTLMathModeSafe` (`MTLLibrary.h` exposes no denorm-preserve flag); `#pragma clang fp contract(off)` prevents FMA contraction.
- **Hardware / release gates:** 100× speedup measurement on a discrete mid-range GPU, `ColumnsView.project(...)` chaining, cross-OS CI matrix (Linux/Windows), and full `tools/ci.sh` remain open.
