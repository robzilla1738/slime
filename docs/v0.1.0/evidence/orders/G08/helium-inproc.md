# G08 Evidence — Optional In-Process Zero-RPC GPU Path (`helium-g08-inproc`)

- **Branch:** `v0.1.0/fix/helium-g08-inproc` (base `ff3f0ad0`, `origin/v0.1.0/fix/jan-progress`)
- **Commits:**
  - `1b16f63c` — `test(G08): add failing in-process zero-RPC GPU shared library ABI test` (TDD red baseline)
  - `07c9a7b2` — `feat(G08): add optional in-process zero-RPC GPU C ABI and safe sidecar crate`
- **Scope:** strictly `runtime/slime-rt-gpu/` and standalone `crates/slime-gpu/inproc/` (mirroring `crates/slime-net/ffi/`). Root `Cargo.toml`, root `Cargo.lock`, `crates/slime-gpu/Cargo.toml`, `crates/slime-gpu/src/` (keeping `unsafe_code = "forbid"` untouched!), and `packages/tensor/` are completely unchanged.

## Design

1. **Optional C ABI (`-DSLIME_GPU_LIB`) in `runtime/slime-rt-gpu/`:**
   - Added `SLIME_GPU_EXPORT`, `SlimeGpuInprocDispatch` (explicit `_pad` for 8-byte alignment), and 14 exported entry points in `slime_gpu_rt.h`: `init`, `shutdown`, `math_mode`, `fault`, `recover`, `alloc`, `free`, `write`, `read`, `compile`, `dispatch`, `copy`, `poll`, `wait`.
   - Shared `do_*` cores and `slime_gpu_rpc_common.h` buffer-aware error/probe helpers (`g_rt_inproc`, `slime_gpu_json_escape_buf`, `slime_gpu_apply_fault`, `slime_gpu_fill_dispatch`, `SLIME_GPU_INPROC_STUBS`) power both the existing stdio-pipe RPC helper executables and the new shared libraries (`libslime_gpu_metal.dylib`, `libslime_gpu_vulkan.{dylib,so}`, `libslime_gpu_d3d12.{dylib,so}` built by `build.sh`).
   - Preserves `int main(void)` under `#else` of `#ifdef SLIME_GPU_LIB` so direct `#include "slime_gpu_metal.m"` test harnesses (`metal_capabilities/driver.m`, `c7_review_probe/driver.m`) continue compiling unchanged.
   - Preserves fail-closed validation across every backend: stale handle, out-of-bounds/NULL read or write, invalid `MATH_MODE`, `queue_fault`, `device_lost`, `recover`, and explicit `E_GPU_UNSUPPORTED` stubs when an SDK/device is unavailable.
   - **Runtime line-count ratchet (`runtime/contracts/check_contracts.py`):** refactoring into shared `do_*` cores reduced total runtime C/Obj-C lines to **`core=4151/4151`**, **`full=46251/46397`** (**`146` lines headroom below ratchet**, net `-131` lines across the 6 modified files in `runtime/slime-rt-gpu/`).

2. **Safe-workspace Rust loader (`crates/slime-gpu/inproc/`):**
   - Standalone `[workspace]` crate (`slime-gpu-inproc`, zero new external dependencies, `Cargo.lock` locked offline to 38 packages) implementing `slime_gpu::GpuBackendDriver` via `InprocGpuDriver`.
   - Isolates `unsafe_code = "deny"` strictly inside `#[cfg(unix)] mod unix` (`dlopen`/`dlsym`/`dlclose`/`dlerror` serialized via `INPROC_BUSY` `Mutex<bool>` + `Condvar` because the C runtimes keep process-global state), keeping `crates/slime-gpu/` 100% `unsafe_code = "forbid"`.
   - Stack-inlines `[u32; 30]`/`[u64; 30]` bindings for zero-allocation hot dispatches, passes `NULL` on empty slices, and returns `None` for `gpu_ns` on async submit (matching stdio RPC semantics).

## Machines and Toolchains

- **macOS ARM64 (physical GPU):** Apple M5 Max, macOS 27.3.1 (Build 26C91), Metal 4 (`architecture: "apple9"`, `device_class: "INTEGRATED_GPU"`, `subgroup_size: 32`, `max_queues: 4`), `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, Apple Clang 21.0.0, Homebrew LLVM/Clang 23, Python 3.15.3.
- **Linux x86-64 (E2B ephemeral sandbox `slime-linux-x64-v2`, auto-killed):** `Linux 6.1.190+ x86_64 GNU/Linux`, `/usr/bin/cc`, Clang 23, Python 3. Note: `/usr/include/vulkan/vulkan.h` and `mesa-vulkan-drivers` are not preinstalled on `slime-linux-x64-v2` (0 vulkan/mesa/lavapipe packages via `dpkg -l`), and no unapproved `apt-get` was run per `AGENTS.md`.

## Exact Commands

```sh
# TDD red baseline at 1b16f63c (failed: missing libslime_gpu_metal.dylib)
python3 -B runtime/slime-rt-gpu/tests/test_inproc_parity.py

# Build runtimes + shared libraries (-Wall -Wextra -Werror)
bash runtime/slime-rt-gpu/build.sh "$OUT"

# C11 live Metal 4 parity + latency benchmark (500 iters, 1,024 f32 = 4 KB axpy)
clang -std=c11 -O2 -Wall -Wextra -Werror runtime/slime-rt-gpu/tests/inproc_bench.c -o "$OUT/inproc_bench"
"$OUT/inproc_bench" "$OUT/slime_gpu_metal" "$OUT/libslime_gpu_metal.dylib" axpy - 500

# Direct #include "slime_gpu_metal.m" driver compile checks
clang -fobjc-arc -framework Metal -framework Foundation crates/slime-gpu/tests/metal_capabilities/driver.m -o "$OUT/metal_cap_driver"
clang -fobjc-arc -framework Metal -framework Foundation crates/slime-gpu/tests/c7_review_probe/driver.m -o "$OUT/c7_probe_driver"

# Python ctypes ABI parity & fail-closed controls
python3 -B runtime/slime-rt-gpu/tests/test_inproc_parity.py

# Rust sidecar live Metal 4 parity, fail-closed checks, and Clippy
SLIME_GPU_RT_DIR="$OUT" cargo test --locked --offline --release --manifest-path crates/slime-gpu/inproc/Cargo.toml -- --nocapture
cargo clippy --locked --offline --manifest-path crates/slime-gpu/inproc/Cargo.toml --all-targets -- -D warnings

# Unchanged slime-gpu regression suite & Clippy
cargo test --locked --offline --release -p slime-gpu \
  --test w1c_native_rt_and_gpu \
  --test g06_metal_execution \
  --test g06_contracts_and_features \
  --test g07_copy_telemetry \
  --test g07_resident_render \
  --test metal_readback \
  --test metal_capabilities \
  --test c7_review_probe \
  --test m01_live_startup_gpum \
  --test t05_device_replay
cargo clippy --locked --offline --no-deps -p slime-gpu --all-targets -- -D warnings

# Runtime amalgamations & contracts
python3 -B runtime/tools/amalgamate.py --check
python3 -B runtime/contracts/check_contracts.py
```

## Before / After and Live Results

- **TDD red baseline (`1b16f63c`):** `test_inproc_parity.py` failed with `FAIL: missing in-process shared library .../libslime_gpu_metal.dylib`.
- **After (`07c9a7b2`) — macOS M5 Max Metal 4:**
  - `test_inproc_parity.py`: `OK: libslime_gpu_metal.dylib backend=metal device=Apple M5 Max`.
  - `DIRECT_INCLUDE_DRIVERS_OK` (`metal_capabilities/driver.m` and `c7_review_probe/driver.m` compiled cleanly).
  - `inproc_bench` (C11, 500 iters, 1,024 `f32` = 4 KB `axpy`, exact bit-for-bit parity on compute + async `WAIT` + `COPY` blit + stale/NULL/invalid-mode/`queue_fault`/`device_lost`/`recover`):
    - Resident sync dispatch: `172.61 µs` (RPC) → **`158.95 µs`** (in-proc), **`1.09×` speedup** (`-13.66 µs`).
    - Write + dispatch + read round-trip: `226.41 µs` (RPC) → **`160.24 µs`** (in-proc), **`1.41×` speedup** (`-66.17 µs`; in-proc unified-memory read/write adds ~`1.29 µs` total over dispatch alone).
  - `slime-gpu-inproc` (`g08_inproc_parity`, release, 300 iters, live Metal 4): **2/2 PASS (`0.30s`)** — bit-exact parity + D3D12 stub and missing-lib fail-closed (`E_GPU_UNSUPPORTED`).
    - Measured run 1 (300 iters, shared host): `rpc_dispatch_us=142.22`, `inproc_dispatch_us=153.54` (`0.93×`), `rpc_rt_us=179.28`, `inproc_rt_us=132.49` (**`1.35×` speedup**).
    - Measured run 2 (300 iters, shared host): `rpc_dispatch_us=162.34`, `inproc_dispatch_us=129.90` (**`1.25×` speedup**), `rpc_rt_us=134.30`, `inproc_rt_us=134.51` (`1.00×`).
    - Note: Metal command-buffer synchronous commit+wait (~`130–160 µs`) dominates single-dispatch latency, and concurrent swarm builds introduce ~`15–25%` host jitter across runs.
  - `slime-gpu-inproc` Clippy `-D warnings`: **0 warnings, 0 errors**.
  - Unchanged `slime-gpu` regression suite (10 integration test targets): **36/36 PASS** (`c7_review_probe` 1/1, `g06_contracts_and_features` 8/8, `g06_metal_execution` 5/5, `g07_copy_telemetry` 1/1, `g07_resident_render` 3/3, `m01_live_startup_gpum` 5/5, `metal_capabilities` 1/1, `metal_readback` 3/3, `t05_device_replay` 6/6, `w1c_native_rt_and_gpu` 3/3).
  - `slime-gpu` Clippy `-D warnings`: **0 warnings, 0 errors**.
  - `amalgamate.py --check`: `runtime amalgamations fresh: 10 files`.
  - `check_contracts.py`: `core=4151/4151 full=46251/46397 headroom=146`. Sole reported issue is the pre-existing stale `crates/slime-mir/src/trusted/inventory.tsv.gz` on base `ff3f0ad0` (fixed independently in `helium-prov-perf`).
- **E2B Linux x86-64 (`slime-linux-x64-v2`, auto-killed):**
  - `build.sh` compiled `slime_gpu_vulkan`, `libslime_gpu_vulkan.so` (`16 KB`), `slime_gpu_d3d12`, and `libslime_gpu_d3d12.so` (`16 KB`) cleanly with `-Wall -Wextra -Werror` as honest `E_GPU_UNSUPPORTED` stubs.
  - `test_inproc_parity.py` verified `slime_gpu_inproc_init` returned `rc=-1`, `E_GPU_UNSUPPORTED Vulkan SDK/headers not installed on this build host`.

## Still Open

- **Live Linux Vulkan 1.3 Lavapipe in-process compile & parity run:** `slime-linux-x64-v2` has no Vulkan headers or Mesa Lavapipe ICD (`boat.dev`'s `slime-v010-base` from G06 is unavailable). Requires a Linux runner image with `libvulkan-dev` and `mesa-vulkan-drivers` preinstalled.
- **Windows D3D12 live hardware compile & parity run:** `slime_gpu_d3d12.c` `#ifdef SLIME_GPU_LIB` path and Windows `LoadLibraryA`/`GetProcAddress` loader remain untested on Windows.
- **In-process texture/render commands:** `CREATE_TEX`, `READ_TEX`, and `RENDER_QUAD` remain stdio-RPC only (`InprocGpuDriver` serves compute buffers, pipelines, dispatches, copies, fences, faults, and recovery).
- **Quiet-machine latency qualification:** measurements above were taken while other swarm builds ran concurrently on the same host.

## Review Rework Addendum (`7d7610b3`)

Fast-forwarded `origin/v0.1.0/review/helium-g08-inproc` (`7d7610b3`) untouched and fixed all 3 bugs plus 2 non-blocking notes from review:

1. **`read_buffer` OOB pre-allocation abort (`crates/slime-gpu/inproc/src/lib.rs`):** tracked `buf_sizes: HashMap<u32, u64>` (clamped `bytes.max(4)` matching C runtimes, cleared on `free`/`recover`) and `device_lost: bool` (`fault("device_lost")` / `fault("clear")` / `recover`), rejecting lost-device/stale/OOB reads **before** calling `Vec::try_reserve_exact`. `read_buffer(1, 0, 1u64 << 50)` now returns `Err(GpuErrorKind::ShaderInvalid)` with 0 bytes allocated.
2. **D3D12 `D3DCOMPILE_IEEE_STRICTNESS` (`runtime/slime-rt-gpu/slime_gpu_d3d12.c:172`):** restored `D3DCOMPILE_IEEE_STRICTNESS` in `D3DCompile`.
3. **Vulkan unaligned SPIR-V cast (`runtime/slime-rt-gpu/slime_gpu_vulkan.c:372-383`):** `slime_gpu_inproc_compile` now copies valid multiple-of-4 payloads into a heap-allocated `uint32_t *aligned` buffer with `memcpy` before `do_compile` (eliminating any `(const uint32_t *)src` cast).
4. **Metal polish (`runtime/slime-rt-gpu/slime_gpu_metal.m:191,234`):** restored `SLIME_GPU_ERR_STALE_HANDLE` on invalid indirect-args buffers and waited on active command buffers (`[g_fences[i].cb waitUntilCompleted]`) inside `slime_gpu_inproc_shutdown` before `reset_resources()`.

### Rework Verification

- `amalgamate.py --check`: fresh (`10 files`).
- Ratchet: **`core=4151/4151 full=46261/46397 headroom=136`**.
- `g08_inproc_parity` (release, 300 iters, live M5 Max Metal 4): **2/2 PASS (`0.60s`)** — `rpc_dispatch_us=321.92`, `inproc_dispatch_us=154.14` (**`2.09x`**), `rpc_rt_us=216.55`, `inproc_rt_us=207.59` (`1.04x`).
- `g08_review_helium_inproc` (release, live M5 Max Metal 4): **8/8 PASS (`0.60s`)** (note: under heavy concurrent load on one earlier run, the test's `30 ms` sleep allowed `t2` to acquire `INPROC_BUSY` before `t1` entered `open`; the mutex+condvar itself remained strictly serialized).
- `test_inproc_parity.py`: `OK: libslime_gpu_metal.dylib backend=metal device=Apple M5 Max`.
- `inproc_bench` (C11, 500 iters, 4 KB `axpy`): `rpc_dispatch_us=174.51 -> inproc_dispatch_us=160.67` (**`1.09x`**), `rpc_rt_us=196.70 -> inproc_rt_us=140.09` (**`1.40x`**).
- Strict Clippy `-D warnings`: `slime-gpu-inproc` **0w/0e**, `slime-gpu` **0w/0e**.
