# Slime GPU Verification Harnesses (`tools/gpu/`)

Every harness consumes **real Slime-emitted shaders** produced by `slime-gpu` (`emit_fixtures`) or `slime build --emit-shaders`. None use hand-written shader substitutes.

## 1. Generate Workgroup & Instanced Shaders

```bash
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:$PATH"
cargo --offline run -p slime-gpu --example emit_fixtures -- target/gpu-fixtures
```

Outputs WGSL, SPIR-V 1.3 (`.spv`), MSL 2.1 (`.msl`), HLSL SM 6.0 (`.hlsl`), and `.manifest.json` for:
- `tiled_reduce` (64-thread workgroup shared-memory tree reduction)
- `tiled_prefix_sum` (64-thread double-buffered Hillis-Steele inclusive scan)
- `tiled_matmul` (`8x8` tiled FP32 matrix multiply)
- `particles_draw` (instanced SoA quad render pass with pruned `vel` column)

## 2. macOS Metal 3 Readback & 120 Hz Pacing (`metal_120hz.m`)

```bash
xcrun clang -fobjc-arc -O2 -Wall -Wextra -Werror tools/gpu/metal_120hz.m \
  -framework Foundation -framework Metal -framework QuartzCore -framework AppKit \
  -o target/gpu-fixtures/metal_120hz

# Fast CI readback + 5s physical 120 Hz run
target/gpu-fixtures/metal_120hz --fixtures target/gpu-fixtures --duration 5 --mode display

# 60s warm-up/verification run
target/gpu-fixtures/metal_120hz --fixtures target/gpu-fixtures --duration 60 --mode display --json target/gpu-fixtures/metal_60s.json

# 10-minute RC sustained 120 Hz run
target/gpu-fixtures/metal_120hz --fixtures target/gpu-fixtures --duration 600 --mode display --json target/gpu-fixtures/metal_600s.json

# Headless offscreen-paced fallback (explicitly labeled offscreen-paced, not display presentation)
target/gpu-fixtures/metal_120hz --fixtures target/gpu-fixtures --duration 5 --mode headless
```

Allocation accounting separates:
- `gpu_resource_allocs_per_frame` (always `0`; all buffers/textures/PSOs allocated once before warmup)
- `host_zone_net_blocks_delta` / `host_zone_net_bytes_delta` (`malloc_zone_statistics` delta over the timed loop)
- `host_thread_malloc_calls_incl_objc_frameworks` (raw `malloc_logger` count including Metal/QuartzCore internal per-command-buffer ObjC objects recycled by `@autoreleasepool`)

## 3. Chrome WebGPU Readback & `timestamp-query` (`webgpu_120hz.mjs`)

Zero external npm dependencies (uses Node's built-in `WebSocket` over CDP).

```bash
# Headless (rAF typically caps at 60 Hz; GPU timestamps reflect real hardware)
node tools/gpu/webgpu_120hz.mjs --fixtures target/gpu-fixtures --frames 600

# Headed on a 120 Hz display (reports true display rAF cadence + GPU timestamps)
node tools/gpu/webgpu_120hz.mjs --fixtures target/gpu-fixtures --frames 600 --headed --json target/gpu-fixtures/webgpu_headed.json
```

## 4. Linux Vulkan 1.2 SPIR-V 1.3 Readback (`vulkan_readback.c`)

Loads Slime-emitted `.spv` compute (`tiled_reduce`, `tiled_prefix_sum`) and graphics (`particles_draw`) shaders via `vkCreateShaderModule` + `vkQueueSubmit` + host-visible coherent readback, explicitly printing `deviceName` and `deviceType` (`CPU` for Lavapipe vs `INTEGRATED_GPU`/`DISCRETE_GPU`).

```bash
bash tools/gpu/run_vulkan.sh target/gpu-fixtures
```

## 5. 25/25 Shader Fixture Metal 3 Execution (`verify_25_metal.mjs`)

Requires a built `slime` CLI (`target/debug/slime` or `SLIME=/path/to/slime`). Compiles all 22 compute fixtures + 3 graphics fixtures (`slimefall/picture/slime.slime`, `apps/lens/web/chart.slime`, `apps/slime_asteroids/main.slime`) and executes every MSL shader via macOS's in-OS Metal 2.1 framework compiler.

```bash
node tools/gpu/verify_25_metal.mjs
```
