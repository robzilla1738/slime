# G06 · Ship real native and browser GPU execution

- **Branch:** `v0.1.0/work/G06-ship-real-native-and-browser-gpu-executi`
- **Base commit:** `24c3bf17bf3079443d69695d21df2593d8203c45` (`origin/v0.1.0/integration` at claim time), merged with latest `origin/v0.1.0/integration` (`d6a732feec3b6350dcb020aaf700aa536b2e006e`, plus final merge check before submission)
- **Proof-first baseline commit:** `ab7deaab71b9fd58ade784eb34802fd5e2191047` (`crates/slime-gpu/tests/g06_proof_baseline.rs`)
- **Separate fixture race-fix commit:** `33da9cd2` (`crates/slime-gpu/tests/workgroup_and_exclusivity.rs`)
- **Implementation commit:** `993f8595`
- **Toolchain:** macOS `27.3.1` (`BuildVersion 26C91`), arm64, Apple M5 Max (40 GPU cores, unified memory, `Metal Support: Metal 4`, `apple9`), `rustc 1.100.1`, `cargo 1.100.1`, Apple/Homebrew `clang 23.1.8`, Node `v26.15.1`, Google Chrome `159.0.8154.113`, WebKit `27.2`, Firefox Nightly `162.0.1`
- **Linux sandbox (deleted after run):** Ubuntu 24.04 x86_64 (`boat.dev`, `--from slime-v010-base`), Khronos `spirv-val`, Mesa Lavapipe `llvmpipe (LLVM 20.1.2, 256 bits)` (`Vulkan 1.4.318`, `device_class: "CPU"` software ICD)

## Summary

G06 ships interchangeable physical Metal, Vulkan, D3D12, and browser WebGPU execution behind `slime_gpu::backend::GpuBackendDriver` and `GpuExecutionSession<D>` (wrapping `GpuResourceTracker` from G05), preserves WebGL2 GLSL ES 3.00 graphics export, adds direct NVPTX ISA 8.0 emission (`slime_gpu::ptx::emit_ptx`), enforces checked device capabilities with explicit portable fallbacks (`E_GPU_UNSUPPORTED`), statically proves compute kernels race-free (`E_GPU_DATA_RACE`), validates reflection and deterministic FIPS 180-4 SHA-256 hashes across every emitted backend (`E_GPU_SHADER_INVALID`), and drives direct native runtimes (`runtime/slime-rt-gpu/`) without adding any Cargo dependencies or `unsafe` Rust to `slime-gpu`.

## Proof-first baseline vs post-fix

On unmodified `24c3bf17`, `crates/slime-gpu/tests/g06_proof_baseline.rs` ran **2 passed; 5 failed**:
- Passing controls: `passing_control_basic_compute_emits_four_backends` ok, `passing_control_webgl2_glsl_es_export_preserved` ok.
- Failing gaps (all 5 now **ok**): `baseline_gap_native_gpu_runtimes_exist`, `baseline_gap_racy_workgroup_read_without_barrier_is_rejected`, `baseline_gap_racy_non_atomic_storage_collision_is_rejected`, `baseline_gap_racy_indirect_storage_scatter_is_rejected`, `baseline_gap_unguarded_workgroup_id_write_is_rejected`.

Separate fixture bug fixed in commit `33da9cd2`: `workgroup_scalar_struct_and_storage_barrier_compile` in `crates/slime-gpu/tests/workgroup_and_exclusivity.rs` wrote non-atomic scalar `shared_flag = 1`, `shared_acc.sum = 42`, and `out[lid.x]` from all 32 lanes without a lane guard or global invocation index. That fixture genuinely races under WGSL/SPIR-V/Metal memory models (independently covered by `slime-vm::gpu_oracle::oracle_rejects_unsupported_vec_binop_and_scalar_workgroup_race`). Guarding the scalar/struct initialization to `lid.x == 0` and indexing `out` by `gid.x` kept every assertion intact and brought `workgroup_and_exclusivity` to **7/7 ok**.

## Real defects found & fixed by hardware execution

1. **Missing `threadgroup` memory allocation on Metal (`slime_gpu_metal.m`):** Naga MSL emits `threadgroup` parameters requiring host `setThreadgroupMemoryLength:atIndex:`; without it Metal silently bound zero bytes. Fixed at root via `MTLComputePipelineReflection` (`MTLPipelineOptionBindingInfo`, `refl.bindings`, `MTLBindingTypeThreadgroupMemory`).
2. **Swapped `DISPATCH` argument order (`slime_gpu_metal.m`, `slime_gpu_vulkan.c`):** `slime_gpu_metal.m` parsed `wait_fences` before `bindings`, and `slime_gpu_vulkan.c` did not skip `ntexs` tokens before `wait_fences`. Aligned both with `slime_gpu_rt.h` (`bindings`, `textures`, `wait_fences`).
3. **Cross-queue event aliasing (`slime_gpu_metal.m`):** Events were keyed by `fence % 4` instead of `qidx`, allowing out-of-order queue signaling. Keyed `FenceSlot.qidx` per queue with release/acquire atomics on `completed`/`faulted`.
4. **Naga 24 MSL CAS helper omission (`naga_emit.rs`):** Manual `TypeInner::Struct` omitted `naga_atomic_compare_exchange_weak_explicit`. Switched to `generate_predeclared_type(PredeclaredType::AtomicCompareExchangeWeakResult(Scalar::U32))`.
5. **Naga 24 HLSL `CompareExchange` unimplemented (`naga_emit.rs`):** Re-lowered strictly for HLSL using tracked `_slime_cas_cmp_*` temporaries and paren-depth-0 argument splitting to emit valid SM 6.0 `InterlockedCompareExchange`.
6. **Naga 24 WGSL missing `enable subgroups;` (`naga_emit.rs`, `lib.rs`, `reflection.rs`):** Browser Tint/WebGPU compilers reject subgroup ops without `enable subgroups;`. Prepended `enable subgroups;\n` after Naga 24 round-trip validation (stripping only that directive when re-parsing via Naga 24 in `lib.rs`/`reflection.rs`).
7. **Naga 24 `f16` runtime-array stride mismatch (`naga_emit.rs`):** Promoted `GpuScalar::F16` arrays to stride >= 4 bytes in Naga's portable `f32` fallback while keeping native `.f16` (2-byte scalar) in direct PTX.
8. **Naga 24 `MatrixUnitMulAdd` `Expression::Literal` scoping (`naga_emit.rs`):** Switched literal indices from `emit_expr` to `append_no_emit`, fixing `ExpressionAlreadyInScope`.
9. **Vulkan descriptor-class mismatch (`slime_gpu_vulkan.c`):** Added a minimal SPIR-V scanner mapping `StorageBuffer` vs `Uniform` bindings per descriptor slot instead of assuming all bindings are storage buffers.

## Devices, drivers, and limits

| Backend | Device | Class | Driver / API | Max buffer (B) | Max workgroup mem (B) | Max WG `[x, y, z]` | Queues | Subgroup size |
| :--- | :--- | :--- | :--- | ---: | ---: | :--- | ---: | ---: |
| Metal (native) | `Apple M5 Max` | `INTEGRATED_GPU` (physical silicon, unified memory) | `Metal 4` (`apple9`) | hardware max reported via `MTLDevice.maxBufferLength` | `MTLDevice.maxThreadgroupMemoryLength` | `[1024, 1024, 1024]` | 4 | 32 |
| WebGPU (Chrome) | Apple M5 Max (`vendor: "apple"`, `architecture: "metal-3"`) | Physical GPU (`isFallbackAdapter: false`) | Chrome `159.0.8154.113` | Dawn adapter limits | Dawn adapter limits | Dawn adapter limits | 1 | 32 (`subgroups` enabled) |
| WebGPU (WebKit) | Apple M5 Max (`vendor: "apple"`, `architecture: "apple"`) | Physical GPU (`isFallbackAdapter: false`) | WebKit `27.2` | WebKit adapter limits | WebKit adapter limits | WebKit adapter limits | 1 | 32 (`subgroups` enabled) |
| Vulkan (software) | `llvmpipe (LLVM 20.1.2, 256 bits)` (`vendor: "Mesa"`) | **`CPU` (software ICD — NOT physical hardware)** | `Vulkan 1.4.318` | `134,217,728` | `32,768` | `[1024, 1024, 1024]` | 1 | 8 |
| Vulkan (macOS) | unavailable (no Vulkan SDK headers) | — | explicit `E_GPU_UNSUPPORTED` | — | — | — | — | — |
| D3D12 (macOS) | unavailable (requires Windows) | — | explicit `E_GPU_UNSUPPORTED` | — | — | — | — | — |

## Emitted kernel suite & SHA-256 provenance (`emit_g06_suite`)

All 15 modules validate cleanly across WGSL, SPIR-V (`spirv-val --target-env vulkan1.3` **15/15 VALID** on Linux), MSL, HLSL (SM 6.0), direct NVPTX ISA 8.0 (`sm_80`, except vertex/fragment `graphics_quad`), and WebGL2 GLSL ES 3.00 (`graphics_quad.0.vert.glsl` + `graphics_quad.1.frag.glsl`). First 12 hex digits of each FIPS 180-4 SHA-256 digest:

| Module | Layout | WGSL | SPIR-V | MSL | HLSL | PTX (`sm_80`) | Entries | Bindings |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | ---: | ---: |
| `prefix_sum_portable` | `13ff3ec006c9` | `b25cda5c1b3b` | `228bd3712de0` | `c556b2e2375c` | `97591fa17f4f` | `1361014e44d3` | 1 | 2 |
| `subgroup_ops` | `38919af2db9c` | `56400993c9af` | `2834be941f46` | `49e62462c137` | `e19403cc21f7` | `de9bcdc07d6b` | 1 | 4 |
| `atomic_ops` | `b20c11e09bf3` | `2a731599e6c7` | `3b0fa8cea1a2` | `e7e046a15cf4` | `66d81c56efda` | `34b0fb4676e2` | 1 | 2 |
| `hash_map_insert` | `bca4d895cd1f` | `464851aac492` | `b5d54dabeced` | `0cd3c4e1efa7` | `263d45eb1f36` | `4d6b466fda96` | 1 | 4 |
| `bitonic_sort_step` | `2f22fe6985a5` | `75496f5f0085` | `b87d8153ab27` | `c09c8e889ae3` | `0308c434a8b7` | `25f96a932be0` | 1 | 2 |
| `ray_cast` | `cbe10765da73` | `7143e8eb4116` | `5160d14ce72b` | `28b1ca2855e2` | `dc3a9052636b` | `023b301af09c` | 1 | 2 |
| `storage_tex_fill` | `b1f97a9602a6` | `335f6241773b` | `57edb8339f4e` | `7899475ef55c` | `57f5f0aa9243` | `a22cfb022b12` | 1 | 1 |
| `indirect_args_writer` | `b3b167f351c0` | `7e5f0d176cf1` | `ee77236087b0` | `00dd87e1ecf0` | `5c05b63a4aa9` | `b6aaf3644064` | 1 | 2 |
| `f16_ops` | `cf7a3d352d80` | `16878ab1bc66` | `b37752fccd41` | `2ce823fb7445` | `210e62d5bf99` | `80b71633e211` | 1 | 2 |
| `matrix_unit_matmul` | `f9e4d8bcaba7` | `9237abf0ded7` | `1ca541ac9dab` | `03c89802990a` | `cacc5e9a6b1f` | `b0d027ca503d` | 1 | 4 |
| `scan_local` | `4cd757e59a56` | `27e57b0b0e3d` | `268ce572ed27` | `268b04bc71b9` | `c487c42d3297` | `4ecc9307a60e` | 1 | 4 |
| `add_block_sums` | `b745af228631` | `937504b76299` | `0a2fdb0b93e0` | `06d345b5b122` | `4c888a1b7528` | `a80ada9b9713` | 1 | 3 |
| `radix_hist` | `37d34bdce645` | `d0d81e6a573b` | `1da32f676247` | `c7573c7cbd60` | `c686770227a7` | `c5150155da81` | 1 | 3 |
| `radix_scatter` | `114618c09492` | `9eb8431ee06b` | `bf1253eec7aa` | `290d99f2ce7f` | `cbd95b210002` | `71463049a00c` | 1 | 5 |
| `graphics_quad` | `6ef0f6df94f1` | `063339d6bef0` | `c034d28d27e9` | `7bbd0b768acf` | `99e192236a0e` | — | 2 | 0 |

## Cross-backend execution matrix

| Check | Metal 4 (`Apple M5 Max`, physical) | Chrome `159` WebGPU (physical) | WebKit `27.2` WebGPU (physical) | Vulkan Lavapipe (`CPU` software ICD) | HLSL SM 6.0 / PTX (`sm_80`) |
| :--- | :---: | :---: | :---: | :---: | :---: |
| `prefix_sum_portable` (64 lanes) | PASS | PASS | PASS | PASS | emitted + reflection validated |
| `subgroup_ops` (scan + ballot + shuffle xor) | PASS (32) | PASS (32) | PASS (32) | PASS (8) | emitted + reflection validated |
| `atomic_ops` (Add/Min/Max/Xor/Or/CAS) | PASS | PASS | PASS | PASS | emitted (`InterlockedCompareExchange` / `.f16`/`.global`) |
| `hash_map_insert` (128 keys -> 64 unique, cnt=2) | PASS | PASS | PASS | PASS | emitted + reflection validated |
| `bitonic_sort_step` (full 128-elem sort) | PASS | PASS | PASS | PASS | emitted + reflection validated |
| `ray_cast` (16x16, <=1 LSB vs CPU) | PASS | PASS | PASS | PASS | emitted + reflection validated |
| `storage_tex_fill` (8x8 `r32uint`) | PASS | PASS | PASS | `spirv-val` VALID | emitted + reflection validated |
| `indirect_args_writer` + indirect dispatch | PASS (`MTLEvent` Q0->Q1) | PASS | PASS | PASS | emitted + reflection validated |
| `f16_ops` (portable `f32` in Naga; `.f16` in PTX) | PASS | PASS | PASS | PASS | `.reg .f16` verified in PTX |
| `matrix_unit_matmul` (8x8 fallback + native `simdgroup_float8x8`) | PASS (both) | PASS (fallback) | PASS (fallback) | PASS (fallback) | emitted + reflection validated |
| `scan_local` + `add_block_sums` (1,048,576 elems) | PASS | PASS | PASS | `spirv-val` VALID | emitted + reflection validated |
| `radix_hist` + `radix_scatter` (full 8-pass sort) | PASS (12,345 + 1,048,576) | — (tested via `bitonic_sort_step`) | — | `spirv-val` VALID | emitted + reflection validated |
| `graphics_quad` render (RGBA `[64,191,255,255]`) | PASS (`RENDER_QUAD`) | PASS (WebGPU + WebGL2 `maxErr=0`) | PASS (WebGPU + WebGL2 `maxErr=0`) | `spirv-val` VALID | emitted + reflection validated |
| Faults: invalid shader / queue fault / device lost / `RECOVER` / OOM | PASS | `uncapturedErrors == 0` | `uncapturedErrors == 0` | PASS (`epoch=2`) | — |

## Raised-bar performance benchmarks (Apple M5 Max, `N = 1,048,576` `u32`, 30 paired trials)

All outputs verified byte-for-byte against CPU reference across all 1,048,576 elements.

Before compiler optimization (`scalar` loads, default `msl_zero_init_workgroup=true`, `msl_force_loop_bounding=true`):
- `prefix_sum`: Slime `0.0635 ms` vs native Metal 4 `0.0468 ms` (`0.7362x`)
- `radix_sort`: Slime `0.6581 ms` vs native Metal 4 `0.4260 ms` (`0.6473x`)

After switching `scan_local`/`add_block_sums` to `vec4u`, hoisting `lt_mask` out of the tile loop in `radix_scatter`, and enabling `CompileOptions::msl_zero_init_workgroup = false` + `msl_force_loop_bounding = false` on those explicitly initialized, statically bounded kernels:
- **Run 1:** `prefix_sum` Slime **`0.0464 ms`** vs native **`0.0465 ms`** (**`1.0027` >= 0.85**); `radix_sort` Slime **`0.4964 ms`** vs native **`0.4259 ms`** (**`0.8579` >= 0.85**).
- **Run 2:** `prefix_sum` Slime **`0.0465 ms`** vs native **`0.0465 ms`** (**`1.0009` >= 0.85**); `radix_sort` Slime **`0.4977 ms`** vs native **`0.4266 ms`** (**`0.8572` >= 0.85**).
- **Native vs Web (1M `u32` `scan_local` + `add_block_sums`):** Apple M5 Max native Metal 4 **`0.0465 ms`** vs Chrome 159 WebGPU (`timestamp-query`, 15 samples) **`0.048792 ms`** (`native_not_slower_than_web: true`). WebKit `27.2` returns quantized `0` for `timestamp-query` (privacy behavior).

## Paired `ci_perf_guard.py` (equal 45-char checkout paths vs `d6a732fe`)

Deterministic binary and cache sizes (zero `SLIME_PERF_OVERRIDE`, `tools/ci_perf_baseline.json` untouched):

| Metric | Baseline (`d6a732fe`) | Candidate (G06) | Delta | Budget |
| :--- | ---: | ---: | ---: | :--- |
| `compiler_bytes` | `32,109,280` B | `32,222,752` B | **`+113,472` B (`+0.353%`)** | <= `+1.0%` PASS |
| `hello.binary_bytes` | `33,528` B | `33,528` B | `+0` B (`+0.000%`) | <= `+1.0%` PASS |
| `dispatch.binary_bytes` | `138,712` B | `138,712` B | `+0` B (`+0.000%`) | <= `+1.0%` PASS |
| `shop.binary_bytes` | `172,312` B | `172,312` B | `+0` B (`+0.000%`) | <= `+1.0%` PASS |
| `order_service.binary_bytes` | `290,072` B | `290,072` B | `+0` B (`+0.000%`) | <= `+1.0%` PASS |
| `dispatch.cache_bytes` | `29,033` B | `29,033` B | `+0` B (`+0.000%`) | <= `+1.0%` PASS |
| `shop.cache_bytes` | `45,059` B | `45,057` B | `-2` B (`-0.004%`) | <= `+1.0%` PASS |
| `order_service.cache_bytes` | `158,364` B | `158,364` B | `+0` B (`+0.000%`) | <= `+1.0%` PASS |

Interleaved 3-block paired timings on the active shared host (median of 3 runs; single-shot initial run saw `release_build_ms` spikes of `+21.9%..+39.9%` under concurrent swarm load):
- `hello.check_ms`: `5.63 -> 6.07` (`+7.8%`), `hello.release_build_ms`: `287.90 -> 290.20` (`+0.8%`)
- `dispatch.check_ms`: `15.41 -> 16.48` (`+6.9%`), `dispatch.release_build_ms`: `1004.86 -> 979.12` (`-2.6%`)
- `shop.check_ms`: `16.79 -> 17.87` (`+6.4%`), `shop.release_build_ms`: `964.91 -> 1037.69` (`+7.5%`)
- `order_service.check_ms`: `28.11 -> 29.73` (`+5.8%`), `order_service.release_build_ms`: `2030.51 -> 2024.74` (`-0.3%`)

None of these four CPU targets execute G06 shader or runtime paths; `check_ms` deltas (`+0.44..+1.62 ms`) reflect `+113 KB` extra compiler binary pages mapped on process launch plus concurrent host load.

## Commands run

```sh
bash runtime/slime-rt-gpu/build.sh
```

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo run --locked -p slime-gpu --example emit_g06_suite -- target/g06-fixtures
```

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-gpu
```

```sh
xcrun clang -O2 -Wall -Wextra -Werror -fobjc-arc -framework Foundation -framework Metal tools/gpu/g06_metal_bench.m -o target/g06_metal_bench && ./target/g06_metal_bench target/g06-fixtures
```

```sh
node tools/gpu/g06_browser_verify.mjs target/g06-fixtures 0.0465
```

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-vm --test gpu_oracle
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-lower --test cpu_gpu_map --test g01_std_gpu_attack --test g01_std_gpu_parity --test t22_gpu_40_shaders
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-cli --test gpu_lang_oracle_e2e
```

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo run --locked -p slime-cli --bin slime -- explain E_GPU_DATA_RACE
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo run --locked -p slime-cli --bin slime -- explain E_GPU_UNSUPPORTED
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo run --locked -p slime-cli --bin slime -- explain E_GPU_QUEUE_FAULT
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo run --locked -p slime-cli --bin slime -- explain E_GPU_SHADER_INVALID
```

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

Linux Vulkan validation (run inside temporary `boat.dev` sandbox from `slime-v010-base`, subsequently deleted):

```sh
for f in target/g06-fixtures/*.spv; do spirv-val --target-env vulkan1.3 "$f"; done
cc -std=c11 -O2 -Wall -Wextra -Werror -Iruntime/slime-rt-gpu runtime/slime-rt-gpu/slime_gpu_vulkan.c -lvulkan -lm -o slime_gpu_vulkan
VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json ./slime_gpu_vulkan
```

## Test results

- `slime-gpu`: **110/110 passed** (`g05_buffer_ownership` 7/7, `g05_metal_lifecycle` 1/1, `g05_review_resources_adversarial` 12/12, `g06_contracts_and_features` 4/4, `g06_metal_execution` 4/4, `g06_proof_baseline` 7/7, `r19_review_gpu_manifest` 2/2, `shader_suite` 14/14, `t22_gpu_core` 52/52, `workgroup_and_exclusivity` 7/7).
- `slime-vm` `gpu_oracle`: **5/5 passed**.
- `slime-lower`: `cpu_gpu_map` **11/11**, `g01_std_gpu_attack` **1/1**, `g01_std_gpu_parity` **3/3**, `t22_gpu_40_shaders` **4/4**.
- `slime-cli` `gpu_lang_oracle_e2e`: **6/6 passed**.
- `slime explain`: all 4 new codes (`E_GPU_DATA_RACE`, `E_GPU_UNSUPPORTED`, `E_GPU_QUEUE_FAULT`, `E_GPU_SHADER_INVALID`) printed cleanly.
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings, 0 errors**.
- `bash tools/check_docs_codeblocks.sh`: **95/95 verified** (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`).
- `python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration`: **clean**.
- `git diff --check`: **clean**.

## Applicable scorecard rows

G06 touches infrastructure serving `A01` (correctness & zero silent fallbacks), `A03` (shader/IR acceptance & race rejections), `A10`/`A12` (resident indirect/multi-queue execution & device-loss recovery), `A11` (explicit capability/fallback planning), `A13` (WebGL2/WebGPU graphics export), `A14` (bounded timing & non-blocking async readback), `A15` (small zero-dependency runtimes, `+0.353%` compiler size), `A19` (no Rust/Blood regression), and `A32` (bit-exact / <=1 LSB parity across Metal 4, Chrome WebGPU, WebKit WebGPU, and Vulkan Lavapipe). Full multi-vendor scorecard campaigns belong to later gates (`M01`, `G07`, `X04`).

## Disclosed limitations & open external checks (`--open` on accept)

1. **`contracts/v007_ops.toml` surface:** Per G05 review guidance, `Gpu.submit`/`wait`/`map`/`cancel`/`readback`/`release`/`device_lost` are not wired into `contracts/v007_ops.toml` here because `checker/expr.rs` is held by `L08`, `contracts/v007_ops.toml` has workspace-wide consumers across unrelated crates, and stubbed ops are forbidden.
2. **Firefox Nightly `162.0.1`:** Cached Playwright JS client sent deprecated `Browser.setDownloadOptions.legacyInterceptor` rejected by Firefox 162's protocol schema; Chrome `159` and WebKit `27.2` ran the full 12-kernel WebGPU + WebGL2 suites.
3. **Naga 24 `f16` portable fallback:** Naga-emitted WGSL/SPIR-V/MSL/HLSL promotes `GpuScalar::F16` to `f32` (stride >= 4 bytes); native `.f16` is emitted directly in PTX (`f16_ops.ptx`).
4. **Open external hardware requirement (cannot be certified by software ICD or macOS host):**
   - Physical discrete Metal GPU (Apple M5 Max is unified memory / `INTEGRATED_GPU`).
   - Physical integrated and discrete Vulkan GPUs (Linux sandbox ran Mesa Lavapipe `CPU` software ICD only).
   - Physical integrated and discrete Direct3D 12 GPUs on Windows (runtime compiles as explicit `E_GPU_UNSUPPORTED` off Windows; HLSL SM 6.0 validated structurally, not compiled with `dxc` on Windows).
   - Physical NVIDIA CUDA GPU for executing emitted PTX `sm_80` kernels (validated structurally via `validate_ptx_text`).
   - Safari Remote Automation UI execution (engine verified via Playwright WebKit `27.2`).
   - Quiet-machine `ci_perf_guard.py` timing rerun after concurrent swarm load subsides.
