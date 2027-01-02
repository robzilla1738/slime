# Q10 Provisional GPU Runtime, In-Proc, PTX & DXR Closures (`helium2-prov-gpu`)

- **Author:** `prov-gpu`
- **Branch:** `v0.1.0/fix/helium2-prov-gpu` (pushed for independent review; not merged)
- **Base:** `64783de04ca17ac8e088f3db6b5e6654b0c8f2bc` (`origin/v0.1.0/integration`)
- **Code Commits:** `550f9f227e90cbeb0f1a9ed50507eb407c6214a1` (Round 1), `1952cbdaca119be9667eda8b7538445782e06299` (Round 2 review fixes after ff-merging `origin/v0.1.0/review/helium2-prov-gpu` @ `f66a8e707761a6fe3e3bc5db718518488c0e00dd` verbatim)
- **Machine:** macOS ARM64 (`Darwin 27.3.0 arm64`, Apple M5 Max / Metal 4); cross-checked on macOS mingw-w64 (`x86_64-w64-mingw32-gcc 16.2.0`), Rust `x86_64-pc-windows-msvc`, and E2B Linux x86-64 (`slime-linux-x64-v2`, `Ubuntu clang 23.1.8`, `gcc 13.3.0`)
- **Toolchain:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, `Homebrew clang version 23.1.8`, `x86_64-w64-mingw32-gcc (GCC) 16.2.0`, `Python 3.15.3`
- **Scope:** strictly `runtime/slime-rt-gpu/`, `crates/slime-gpu/`, and `docs/v0.1.0/evidence/orders/Q10/helium2-prov-gpu.md`. `crates/slime-gpu` retains `#![forbid(unsafe_code)]` (workspace lint); all `unsafe` FFI remains isolated inside `crates/slime-gpu/inproc/src/lib.rs`.

## Changes (`550f9f227e90cbeb0f1a9ed50507eb407c6214a1`)

1. **G08 — In-process zero-RPC ABI, Windows loader, and parallel test races**
   - `runtime/slime-rt-gpu/slime_gpu_rt.h`, `slime_gpu_rpc_common.h`, `slime_gpu_metal.m`, `slime_gpu_vulkan.c`, `slime_gpu_d3d12.c`: added `slime_gpu_inproc_create_tex`, `slime_gpu_inproc_read_tex`, and `slime_gpu_inproc_render_quad` (17 exported C ABI symbols total, plus stubs in `SLIME_GPU_INPROC_STUBS`), factored shared `slime_gpu_parse_math_mode`, `slime_gpu_parse_tex_fmt_code`, `slime_gpu_check_tex_bytes`, and `slime_gpu_check_out_buf` helpers, and compacted `slime_gpu_metal.m` (`425 -> 279` lines, keeping `tex_id` to avoid Objective-C `id` shadowing).
   - `crates/slime-gpu/inproc/src/lib.rs`: added `#[cfg(windows)] mod sys` (`LoadLibraryA`/`GetProcAddress`/`FreeLibrary`/`GetLastError` via `#[link(name = "kernel32")] extern "system"`) alongside Unix `dlopen`/`dlsym`/`dlclose`/`dlerror`; wired `create_storage_texture`, `read_storage_texture`, and `render_quad` with `tex_sizes` tracking, `try_reserve_exact`, and overflow checks; accepted `default | strict | safe | fast` in `set_math_mode`.
   - `crates/slime-gpu/inproc/tests/g08_inproc_parity.rs`: replaced shared temp-dir collision with `AtomicU64` + `std::process::id()`; added `inproc_storage_texture_and_render_quad_match_rpc_bit_exact` testing live Metal 4 `strict` math mode, `CREATE_TEX`/`READ_TEX`/`RENDER_QUAD` parity vs stdio RPC, and fail-closed errors.
   - `crates/slime-gpu/inproc/tests/g08_review_helium_inproc.rs`: replaced racy `thread::sleep(Duration::from_millis(30))` in `inproc_busy_serializes_concurrent_threads` with deterministic `Mutex<bool>` + `Condvar` handoff after `t1` acquires `INPROC_BUSY`.

2. **G06 / T05 — D3D12 & Vulkan runtime parity**
   - `runtime/slime-rt-gpu/slime_gpu_d3d12.c`: added `#define WIDL_C_INLINE_WRAPPERS` for MinGW, queried real `D3D12_FEATURE_DATA_D3D12_OPTIONS1` (`WaveOps`, `WaveLaneCountMin`, `Int64ShaderOps`), `D3D12_FEATURE_DATA_ARCHITECTURE1` (`UMA`), and `D3D12_FEATURE_DATA_D3D12_OPTIONS5` (`RaytracingTier >= D3D12_RAYTRACING_TIER_1_1`); populated `.max_queues = SLIME_GPU_MAX_QUEUES`, `.subgroup_size = sg`, and dynamic `features_json` (no unimplemented `storage_atomics_f32`/`matrix_units`/`float64`/`half_float`); added timestamp query heap (`D3D12_QUERY_HEAP_TYPE_TIMESTAMP` + `GetTimestampFrequency`) for real `gpu_ns` on `COPY`/`DISPATCH`/`POLL`/`WAIT`; added dedicated `DIRECT` `g_gfx_queue` + `g_gfx_root_sig`, `CREATE_TEX`, `READ_TEX` (256-byte row-pitch alignment with overflow-safe `UINT_MAX - 255u` and `~(uint64_t)255u`), `RENDER_QUAD`, and `MATH_MODE` (`default`/`strict`/`safe`/`fast`, preserving `D3DCOMPILE_IEEE_STRICTNESS`).
   - `runtime/slime-rt-gpu/slime_gpu_vulkan.c`: added `MATH_MODE` (`default`/`strict`/`safe`/`fast` tracking & validation), graphics-capable queue preference (`g_has_graphics`), `vk_create_img2d`, `vk_begin_cmd`, `copy_spv_aligned` (preserving no `(const uint32_t *)src` cast), and full `RENDER_QUAD` render pass with `VkSubpassDependency` (`COLOR_ATTACHMENT_OUTPUT` write -> `TRANSFER` read) and readback copy in both `SLIME_GPU_LIB` and RPC `main()`.
   - `crates/slime-gpu/src/native_rt.rs`: updated `set_math_mode` to accept `default | strict | safe | fast`.

3. **G06 — Direct PTX emission gaps (`crates/slime-gpu/src/ptx.rs`)**
   - Implemented `f16` vector arrays (`Std430`: `vec2=4`, `vec3=8`, `vec4=8`; `Std140` still rejected as `Unsupported`), `f16` vector load/store (`ld/st.{space}.v2/v4.b16`, `Tri` 3x `.b16` at `+0/+2/+4`), promoted `f16` `Div` (`cvt.f32.f16` -> `div.rn.f32` -> `cvt.rn.f16.f32`), `f32` atomic `Sub` (`neg.f32` + `atom.{space}.add.f32`), scalar/vector/`f16`-promoted math intrinsics (`Sqrt`, `InverseSqrt`, `Fma`, `Min`, `Max`, `Clamp`, `Mix`, `Floor`, `Ceil`, `Round`, `Fract`, `Exp2`, `Log2`, `Exp`, `Log`, `Pow`, `Abs`, `Sin`, `Cos`, `Tan`, `DivRn` emitting `rcp.rn.f32` for `1.0 / x`), and 16-bit `Bitcast` (`mov.b16` / `mov.b32`).
   - Added `crates/slime-gpu/tests/g06_ptx_gaps.rs` (4 tests) and updated the 2 obsolete gap-asserting checks in `crates/slime-gpu/tests/g06_contracts_and_features.rs` (`Tan` now verified valid with `Asin` negative control kept `Unsupported`; D3D12 probe test now asserts real `CheckFeatureSupport`/timestamp/feature wiring and forbids unimplemented fakes).

4. **Y07 — D3D12 DXR 1.1 HLSL ray-query emitter (`crates/slime-gpu/src/ray_query.rs`, `src/lib.rs`)**
   - Added `RayQueryTarget::D3d12DxrHlsl`, `RayQueryArtifact.hlsl: Option<String>`, and `emit_d3d12_ray_query_hlsl` (re-exported in `lib.rs`).
   - Handles all 4 `RayQueryFlags` combinations, emits `RayQuery<...>`, `TraceRayInline`, `Proceed`, `CommittedStatus`, `COMMITTED_TRIANGLE_HIT`, `CommittedTriangleBarycentrics`, `CommittedRayT`, `CommittedPrimitiveIndex`, `CommittedInstanceID`, finiteness guards, and 32-byte `RayHitGpu` ABI, with strict backend/feature capability gating.
   - Added `crates/slime-gpu/tests/y07_dxr_hlsl.rs` (2 tests).

## Design Notes

- **Existing enum name preserved:** The task brief mentioned `RayQueryBackend::D3d12DxrHlsl`; the existing public enum in `crates/slime-gpu/src/ray_query.rs` is `RayQueryTarget`, so we extended `RayQueryTarget::D3d12DxrHlsl` to stay source-compatible with existing callers and tests.
- **`MATH_MODE` values:** Existing contracts (`slime_gpu_metal.m`, `native_rt.rs`, `inproc/src/lib.rs`) use `default | safe | fast`; we accepted all four (`default | strict | safe | fast`) across Metal, Vulkan, D3D12, `native_rt.rs`, and `inproc/src/lib.rs` (Metal `strict` -> `MTLMathModeSafe` + precise; D3D12 `strict` -> `D3DCOMPILE_IEEE_STRICTNESS | D3DCOMPILE_OPTIMIZATION_LEVEL0`, `default`/`safe` -> `D3DCOMPILE_IEEE_STRICTNESS`, `fast` -> `D3DCOMPILE_OPTIMIZATION_LEVEL3`).

## Exact Verification Commands

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm@23/bin:/opt/homebrew/opt/lld@23/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
RT_OUT="$PWD/../../targets/helium2-prov-gpu-rt"

wc -l runtime/slime-rt-gpu/*.c runtime/slime-rt-gpu/*.m runtime/slime-rt-gpu/*.h
python3 -B runtime/contracts/check_contracts.py
bash runtime/slime-rt-gpu/build.sh "$RT_OUT"
python3 runtime/slime-rt-gpu/tests/test_inproc_parity.py
python3 runtime/slime-rt-gpu/tests/test_spirv_bindings.py
x86_64-w64-mingw32-gcc -std=c11 -O2 -Wall -Wextra -Werror runtime/slime-rt-gpu/slime_gpu_d3d12.c -ld3d12 -ldxgi -ld3dcompiler -lole32 -ldxguid -luuid -o "$RT_OUT/slime_gpu_d3d12.exe"
x86_64-w64-mingw32-gcc -std=c11 -O2 -Wall -Wextra -Werror -DSLIME_GPU_LIB -shared runtime/slime-rt-gpu/slime_gpu_d3d12.c -ld3d12 -ldxgi -ld3dcompiler -lole32 -ldxguid -luuid -o "$RT_OUT/slime_gpu_d3d12.dll"

CARGO_TARGET_DIR="$PWD/../../targets/helium2-prov-gpu" cargo clippy --locked --offline -p slime-gpu --all-targets -- -D warnings
CARGO_TARGET_DIR="$PWD/../../targets/helium2-prov-gpu" cargo test --locked --offline -p slime-gpu
CARGO_TARGET_DIR="$PWD/../../targets/helium2-prov-gpu-inproc" cargo clippy --locked --offline --manifest-path crates/slime-gpu/inproc/Cargo.toml --all-targets -- -D warnings
for i in $(seq 1 10); do CARGO_TARGET_DIR="$PWD/../../targets/helium2-prov-gpu-inproc" cargo test --locked --offline --manifest-path crates/slime-gpu/inproc/Cargo.toml || exit 1; done
CARGO_TARGET_DIR="$PWD/../../targets/helium2-prov-gpu-inproc" cargo check --locked --offline --manifest-path crates/slime-gpu/inproc/Cargo.toml --target x86_64-pc-windows-msvc
```

E2B Linux x86-64 check (`slime_e2b.py run --name helium2-prov-gpu-vk --template slime-linux-x64-v2 --timeout 180 --bundle "$RT_OUT/rt_gpu.tar.gz"`):

```sh
if [ -f /usr/include/vulkan/vulkan.h ]; then
  gcc -std=c11 -O2 -Wall -Wextra -Werror slime_gpu_vulkan.c -lvulkan -o /tmp/vkcheck/slime_gpu_vulkan_gcc
  gcc -std=c11 -O2 -Wall -Wextra -Werror -DSLIME_GPU_LIB -shared -fPIC slime_gpu_vulkan.c -lvulkan -o /tmp/vkcheck/libslime_gpu_vulkan_gcc.so
  clang -std=c11 -O2 -Wall -Wextra -Werror slime_gpu_vulkan.c -lvulkan -o /tmp/vkcheck/slime_gpu_vulkan_clang
  clang -std=c11 -O2 -Wall -Wextra -Werror -DSLIME_GPU_LIB -shared -fPIC slime_gpu_vulkan.c -lvulkan -o /tmp/vkcheck/libslime_gpu_vulkan_clang.so
else
  gcc -std=c11 -O2 -Wall -Wextra -Werror slime_gpu_vulkan.c -o /tmp/vkcheck/slime_gpu_vulkan_stub
  gcc -std=c11 -O2 -Wall -Wextra -Werror -DSLIME_GPU_LIB -shared -fPIC slime_gpu_vulkan.c -o /tmp/vkcheck/libslime_gpu_vulkan_stub.so
fi
```

## Observed Results (Before -> After)

- **TDD red before fix:**
  - `g06_ptx_gaps`: `0/4` passed (`f16` vector arrays, `f32` atomic sub, `f16` math intrinsics, and 16-bit bitcasts all returned `not implemented`).
  - `y07_dxr_hlsl`: failed to compile (missing `RayQueryTarget::D3d12DxrHlsl`, `RayQueryArtifact.hlsl`, `emit_d3d12_ray_query_hlsl`).
  - `g08_inproc_parity`: failed to compile (missing `create_storage_texture`, `read_storage_texture`, `render_quad`); `g08_inproc_parity.rs` previously raced on shared temp dir, and `g08_review_helium_inproc::inproc_busy_serializes_concurrent_threads` failed under parallel contention due to `thread::sleep(30ms)`.
- **Line ratchet (`runtime/contracts/check_contracts.py`):**
  - Before compaction: `46,496 / 46,397` (`+99` over ratchet).
  - After compacting `slime_gpu_metal.m` (`425 -> 279` lines): **`46,351 / 46,397`** (`-46` headroom below ratchet; `-39` vs base `46,390`). `runtime/slime-rt-gpu/` total: `1,427` lines (`d3d12=391`, `vulkan=441`, `metal=279`, `rpc_common=219`, `rt.h=60`, `metal_readback.h=37`).
  - Exit 0: `contracts OK: 721 exported functions across 11 services; slime-rt-c 4151 / 8000 lines; ownership/errors/threads complete; C declarations compile; amalgamations, Slime binding, inventory and wrappers fresh`.
- **macOS Metal 4 build & parity (`Apple M5 Max`):**
  - `runtime/slime-rt-gpu/build.sh`: built `slime_gpu_metal`/`libslime_gpu_metal.dylib`, `slime_gpu_vulkan`/`libslime_gpu_vulkan.dylib` (stub; no Vulkan headers), `slime_gpu_d3d12`/`libslime_gpu_d3d12.dylib` cleanly (`-Wall -Wextra -Werror`).
  - `test_inproc_parity.py`: `OK: libslime_gpu_metal.dylib backend=metal device=Apple M5 Max`.
  - `test_spirv_bindings.py`: `test_spirv_bindings: OK (count=3, SB/UB/SI, set0 default, set1 ignored, b30 rejected)`.
- **Windows cross-compile:**
  - `x86_64-w64-mingw32-gcc 16.2.0 -std=c11 -O2 -Wall -Wextra -Werror`: linked `slime_gpu_d3d12.exe` (`423K`) and `slime_gpu_d3d12.dll` (`389K`) with zero warnings.
  - `cargo check --locked --offline --manifest-path crates/slime-gpu/inproc/Cargo.toml --target x86_64-pc-windows-msvc`: PASS (`WIN_MSVC_CHECK_OK`, `7.38s`).
- **E2B Linux x86-64 (`slime-linux-x64-v2`):**
  - `HAVE_VULKAN_HEADER=0` (`libvulkan-dev` absent in template); stub compile passed (`E2B_STUB_VULKAN_COMPILE_OK`, `E2B_EXIT=0`, sandbox auto-killed, `ACTIVE=0/6`).
- **Rust tests & strict Clippy (default parallel threads):**
  - `cargo clippy --locked --offline -p slime-gpu --all-targets -- -D warnings`: PASS (0 warnings).
  - `cargo test --locked --offline -p slime-gpu`: **`261 passed, 0 failed, 0 ignored across 45 binaries`** (incl. `g06_ptx_gaps` 4/4, `y07_dxr_hlsl` 2/2, `g06_contracts_and_features` 8/8, `g06_ptx_all14` 3/3, `g06_review_spruce_ptx_adversarial` 11/11, `g06_metal_execution` 5/5, `c7_metal_rows_review` 1/1, `w1c_native_rt_and_gpu` 3/3, `y07_ray_query` 6/6, `y07_live_metal_ray_query` 1/1, `y07_review_spruce_ray_query_adversarial` 5/5).
  - `cargo clippy --locked --offline --manifest-path crates/slime-gpu/inproc/Cargo.toml --all-targets -- -D warnings`: PASS (0 warnings).
  - `cargo test --locked --offline --manifest-path crates/slime-gpu/inproc/Cargo.toml` (10 consecutive default-parallel runs): **10/10 PASS** (`g08_inproc_parity` 3/3 incl. live Metal 4 `CREATE_TEX`/`READ_TEX`/`RENDER_QUAD` parity vs stdio RPC; `g08_review_helium_inproc` 8/8 incl. `inproc_busy_serializes_concurrent_threads`, `d3d12_preserves_ieee_strictness`, `vulkan_avoids_unaligned_spirv_cast`).

## Still Open (Requires Missing Headers / Physical Hardware)

- **Real `<vulkan/vulkan.h>` compile/link & Vulkan GPU execution:** neither macOS nor E2B `slime-linux-x64-v2` has `<vulkan/vulkan.h>` installed; `slime_gpu_vulkan.c` was compiled only in stub mode on both hosts (plus `test_spirv_bindings.py` host C unit test covering `detect_spirv_bindings` and `spirv_has_fast_math`). Real Vulkan header compilation with `-Wall -Wextra -Werror` and live ICD execution remain open.
- **Physical Windows D3D12 / DXR 1.1 execution:** `slime_gpu_d3d12.c` cross-compiled/linked cleanly via mingw-w64 and `slime-gpu-inproc` type-checked for `x86_64-pc-windows-msvc`, but live D3D12/DXR 1.1 adapter execution and `dxc` HLSL validation require a Windows GPU host.
- **Physical NVIDIA PTX execution:** emitted PTX is validated structurally via `validate_ptx_text`, not executed via `ptxas`/CUDA on NVIDIA hardware.

## Round 2 Review Fixes (`1952cbdaca119be9667eda8b7538445782e06299`)

Fast-forward merged `origin/v0.1.0/review/helium2-prov-gpu` (`f66a8e707761a6fe3e3bc5db718518488c0e00dd`; `crates/slime-gpu/tests/test_rev_alpha_blind_prov_gpu.rs` kept verbatim, unmodified) and fixed all 3 P1 blockers plus both non-blocking items from review:

1. **P1 D3D12 honest `features_json` (`runtime/slime-rt-gpu/slime_gpu_d3d12.c`, `crates/slime-gpu/tests/g06_contracts_and_features.rs`):** Advertises only features executable under the current FXC `cs_5_0` + `max_texs = 0` compute path (`storage_atomics_u32`, `storage_atomics_i32`, `indirect_dispatch`, `async_readback`, `multi_queue`, and `timestamp_query` when `g_has_timestamps`). Removed `storage_textures`, `subgroups*`, `int64`, and `ray_query` from `features_json` (and removed unused `OPTIONS5` query) while retaining `OPTIONS1`/`ARCHITECTURE1` for real hardware `subgroup_size` and `device_class`. Updated `g06_contracts_and_features.rs` to check JSON-quoted `"\"<feat>\""` so `uint64_t` never false-matches `"int64"`, forbidding all unimplemented features.
2. **P1 D3D12 `d3d_idle()` multi-queue drain (`runtime/slime-rt-gpu/slime_gpu_d3d12.c`):** Changed `d3d_idle()` to drain all `SLIME_GPU_MAX_QUEUES` compute queues plus `g_gfx_queue`. Also moved the `fslot < 0` check before `ID3D12CommandQueue_ExecuteCommandLists` in `submit_cmd()`.
3. **P1 Vulkan `MATH_MODE` enforcement (`runtime/slime-rt-gpu/slime_gpu_vulkan.c`, `runtime/slime-rt-gpu/tests/test_spirv_bindings.py`):** `do_math_mode()` now rejects `"fast"` with `SLIME_GPU_ERR_UNSUPPORTED` (precompiled SPIR-V cannot gain fast-math at load time); under `"strict"`/`"safe"`, added `spirv_has_fast_math()` called from both `do_compile()` and `do_render_quad()` to reject SPIR-V containing nonzero `OpDecorate` (`71`) or `OpMemberDecorate` (`72`) `FPFastMathMode` (`40`) decorations (leaving `NoContraction` `42` and zero masks allowed). Extended `test_spirv_bindings.py` to compile and execute `spirv_has_fast_math()` with `clang -std=c11 -Wall -Wextra -Werror` across clean, `NoContraction`, zero-mask, `OpDecorate`, `OpMemberDecorate`, short-header, and truncated-instruction cases.
4. **In-proc overflow check ordering (`crates/slime-gpu/inproc/src/lib.rs`):** Validated `tex_bpp(fmt)` and `w * h * bpp` overflow before calling `self.f_create_tex(...)` so no texture slot leaks on error.

### Round 2 Observed Results

- `check_contracts.py`: **EXIT 0**, **`46,361 / 46,397`** (`runtime/slime-rt-gpu/` total `1,437` lines: `d3d12=390`, `vulkan=452`, `metal=279`, `rpc_common=219`, `rt.h=60`, `metal_readback.h=37`; `-36` below ratchet, `-29` vs base `46,390`).
- macOS Metal 4 `build.sh`: OK; `test_inproc_parity.py`: `OK: libslime_gpu_metal.dylib backend=metal device=Apple M5 Max`.
- `test_spirv_bindings.py`: `test_spirv_bindings: OK (count=3, SB/UB/SI, set0 default, set1 ignored, b30 rejected, fast-math scanner OK)`.
- `x86_64-w64-mingw32-gcc 16.2.0 -std=c11 -O2 -Wall -Wextra -Werror`: linked `slime_gpu_d3d12.exe` (`422K`) and `slime_gpu_d3d12.dll` (`388K`) with zero warnings.
- `cargo clippy --locked --offline -p slime-gpu --all-targets -- -D warnings`: PASS.
- `cargo test --locked --offline -p slime-gpu`: **`269 passed, 0 failed, 0 ignored across 46 binaries`** (incl. verbatim `test_rev_alpha_blind_prov_gpu` **8/8**, `g06_contracts_and_features` **8/8**, `g06_ptx_gaps` **4/4**, `y07_dxr_hlsl` **2/2**).
- Note: on the first concurrent run of `w1c_native_rt_and_gpu` before `target/slime-rt-gpu` existed, two tests raced in `build.sh` (`ld: errno=17 (File exists)` — pre-existing test harness issue, untouched); rerunning `w1c_native_rt_and_gpu` passed **3/3** and the full `cargo test -p slime-gpu` passed **269/269**.
- `cargo clippy --locked --offline --manifest-path crates/slime-gpu/inproc/Cargo.toml --all-targets -- -D warnings`: PASS.
- `cargo test --locked --offline --manifest-path crates/slime-gpu/inproc/Cargo.toml` (3 consecutive default-parallel runs): **3/3 PASS** (`3/3` + `8/8` each).
- `cargo check --locked --offline --manifest-path crates/slime-gpu/inproc/Cargo.toml --target x86_64-pc-windows-msvc`: PASS.
