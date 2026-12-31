# Slime Specification — 03 · CPU and GPU Shaders (compiler 0.0.10)

Slime keeps GPU compute explicit and hardware-sympathetic while making CPU/GPU data hazards impossible in safe code. Pure, `@no_alloc` functions compile through **Naga 24** to **WGSL** (WebGPU), **SPIR-V 1.3** (Vulkan), **MSL 2.1** (Metal), and **HLSL SM 6.0** (Direct3D 12), sharing `@copy` structs, math helpers, and `table<T>`/`columns<T>` layouts with CPU code.

For a WebGL2 host, see [GLSL ES 3.00 output and reflected binding names](../v0.0.8-webgl2.md).

---

## 1. Shader Entry Points

| Annotation | Stage | Key Attributes / Inputs | Output |
| :--- | :--- | :--- | :--- |
| `@gpu(vertex)` | Vertex | Per-instance structs or `@location(n)`, `@builtin(vertex_index \| instance_index)`, `@uniform`, `@storage(read)` | Struct with `@builtin(position)` + `@location(n)` varyings |
| `@gpu(fragment)` | Fragment | Matching varying struct, `@builtin(position \| front_facing)`, `@uniform`, `@storage(read)` | `@location(0) vec4` or color-target struct |
| `@gpu(compute)` | Compute | `@workgroup_size(x, y, z)` (shorthand `(x)`), `@builtin(global_invocation_id \| local_invocation_id \| workgroup_id)`, `@uniform`, `@storage(read \| read_write)` (`[T]`, `gpu_buf<T>`, `gpu_columns<T>`) | `()` |
| `@cpu_gpu` | Explicit compute kernel | Builtins and storage bindings, default workgroup of 64 lanes in X | `()` |
| `@cpu_gpu` (v0.0.6 preview) | Pointwise map | One value per input buffer element, optional broadcast `@uniform` values | One host-shareable value |

Additional v0.5 shader features: **`@interpolate(flat)`** on `@location(n)` varyings (rejecting unknown modes with `E0203`), `@storage` buffers forwarded directly into specialized `@gpu` helper functions, math intrinsics **`refract`, `sign`, `asin`, `acos`, `exp2`**, and explicit **`@binding(group, slot)` collision diagnostics (`E0331`)**.

```slime
@copy
struct Camera {
    view_proj: mat4,
    time: f32,
}

@copy
struct Particle {
    pos: vec2,
    vel: vec2,
    life: f32 where self >= 0.0,
    color: vec4,
}

@copy
struct ParticleVarying {
    @builtin(position) clip_pos: vec4,
    @location(0) uv: vec2,
    @location(1) color: vec4,
}

@no_alloc
fn fade_color(color: vec4, alpha_scale: f32) -> vec4 {
    vec4(color.rgb, clamp(color.a * alpha_scale, 0.0, 1.0))
}

@gpu(vertex)
fn particle_vert(
    p: Particle,
    @uniform cam: Camera,
    @builtin(vertex_index) vi: u32,
) -> ParticleVarying {
    let corners = [vec2(-1.0, -1.0), vec2(1.0, -1.0), vec2(-1.0, 1.0), vec2(1.0, 1.0)]
    let uv = corners[vi % 4u32]
    ParticleVarying {
        clip_pos: cam.view_proj * vec4(p.pos + uv * 4.0, 0.0, 1.0),
        uv,
        color: fade_color(p.color, clamp(p.life, 0.0, 1.0)),
    }
}

@gpu(fragment)
fn particle_frag(input: ParticleVarying) -> @location(0) vec4 {
    fade_color(input.color, clamp(1.0 - input.uv.len_sq(), 0.0, 1.0))
}

@gpu(compute)
@workgroup_size(64)
fn tiled_scale(
    @builtin(local_invocation_id) lid: vec3u,
    @builtin(global_invocation_id) gid: vec3u,
    @storage(read) input: gpu_buf<f32>,
    @storage(read_write) output: gpu_columns<f32>,
) {
    @workgroup_var var tile: [f32; 64]
    let li = lid.x
    let gi = gid.x
    tile[li] = input[gi]
    Gpu.workgroup_barrier()
    output[gi] = tile[li] * 2.0f32
}
```

---

### Pointwise CPU/GPU functions (v0.0.6 preview)

Write the calculation once. On the CPU, each call computes one result. On the GPU, the compiler emits that function as a helper plus a compute entry point which maps it across the input buffers. Other shaders can call the helper directly.

```slime,run
@cpu_gpu
fn integrate(x: f32, velocity: f32, @uniform dt: f32) -> f32 {
    x + velocity * dt
}

test "scalar integration" {
    assert integrate(1.0, 2.0, 0.25) == 1.5
}
```

Inputs are bound in parameter order. Each plain input uses a read-only storage array. Uniform arguments are shared across all invocations. The last two bindings are the output storage array and a `u32` count uniform. In the generated manifest, the `pointwise` field on the entry gives the workgroup width and names of the inputs, output and count. Match those names with the storage and uniform records to obtain binding numbers and element strides. Use the per-entry Metal slots for MSL. Explicit slots reserved by other entry points are skipped.

The host supplies non-overlapping output and input buffers of at least `count` elements and dispatches `ceil(count / width)` workgroups in X, one each in Y and Z. The generated guard skips tail lanes before loading or writing. Count is supplied by the host, so an oversized count is invalid. The default width is 64. Use `@workgroup_size(width)` for another width.

Use concrete free functions with read parameters, GPU-compatible host-shareable types and no capabilities. The host chooses the CPU or GPU path and handles dispatch. Use explicit `@gpu(compute)` for multidimensional indexing and synchronization. Floating-point contraction and transcendental functions can differ by backend.

For reproducible quotients use [`div_rn`](01-grammar-and-types.md#31-scalars--math-types). The compiler emits one shared scalar shader helper when a module uses this operation. It normalizes the operands and uses an integer remainder to resolve rounding, including ties at the subnormal boundary. This costs extra instructions compared with `/`. Preservation of subnormal inputs and outputs, signed zero and nonfinite values depends on the device and execution environment. NaN payloads are unspecified. See the [device results](../v0.6-report.md#explicit-nearest-division).

For finite `f32`, `vec2`, `vec3` and `vec4`, `round` follows the [language rule](01-grammar-and-types.md#31-scalars--math-types) component by component. Earlier GPU builds could return the even neighbor on exact ties. For example, a shader quantizing `0.5` now returns `1.0`. The generated code tests the distance from the integer below the magnitude and restores the original sign bit, including on zero. This contract concerns the value passed to `round`. A preceding computation can itself produce a different input on another backend.

For `vec2`, `vec3` and `vec4`, the CPU and shader simulator compute the length as the square root of the sum of binary32 squares. If the computed length is zero, `normalize` returns positive zero in every lane, including for negative-zero inputs and for nonzero inputs whose squares round to zero. Otherwise it divides each lane by the length.

GPU shaders use one shared helper for each width normalized in a module. It divides by the hardware length for lengths at least 2⁻⁵⁰. Below that threshold it scales the squares into normal arithmetic and rounds each square to the required precision before summing. This preserves the zero-length rule and recovers contributions from small squares on devices that flush subnormal intermediates. Accumulation, square root and division still use shader arithmetic, so nonzero results can differ across backends. Device behavior applies to nonfinite inputs and to subnormal inputs or results. See the [normalization results](../v0.6-report.md#vector-normalization-across-cpu-and-gpu).

Run `slime test examples/07_cpu_gpu.slime --gpu-oracle --json` to exercise the generated map in the shader simulator. For workgroup width *w*, two workgroups receive *w + 1* zero-filled input records and zero-valued uniforms. The simulator checks that every active output has the declared type and every remaining output stays untouched. It allocates exactly the active input length, so an unguarded tail read also fails. Successful map results include `verified_records` and `untouched_tail` (65 and 63 at the default width). These counts measure dispatch coverage. Use representative input data and independent expected results to check the arithmetic.

GPU division can differ from the CPU even for ordinary finite inputs. The [vector tests](../v0.6-report.md#vector-arithmetic-and-pointwise-coverage) record the observed differences for a specific family of reciprocals. Slime now emits Metal's safe arithmetic pragma to prevent reciprocal substitution and selects the precise square root for normalization. This applies to the Metal source itself, including when a host uses default compiler options. Use `div_rn` when a shader needs explicit round-to-nearest division across targets.

Try [the particle example](../../examples/07_cpu_gpu.slime) with `slime test examples/07_cpu_gpu.slime` and `slime build examples/07_cpu_gpu.slime --lib --target web --release --emit-shaders`. Run `cargo test -p slime-lower --test cpu_gpu_map` to check the CPU result and four shader formats. On macOS the test compares actual Metal output for 67 particles with the VM and checks that all 61 spare lanes leave the trailing bytes unchanged.

### Running a map in the browser

```sh
slime build examples/07_cpu_gpu.slime --target web --lib --release --emit-compute --out dist
```

`--emit-compute` adds a batched Wasm loop, a standalone ES module and TypeScript declarations. Existing library exports stay available. Serve the generated `.compute.mjs`, `.wgsl` and `.wasm` together over HTTPS or localhost. The loader fetches only the selected backend's code. A release build embeds a compact loader with the same exports, binding table and checks. Debug builds retain the readable source. Slime carries both versions, so building offline requires no JavaScript toolchain.

```js
import { loadCompute } from "./dist/07_cpu_gpu.compute.mjs"

const step = await loadCompute("advance", { backend: "auto" })
console.log(step.backend, step.fallbackReason)
const particles = new Float32Array([0, 1, 2, 0]) // x, y, vx, vy
const next = new Float32Array(particles.length)
const dt = new Float32Array([0.25])
try {
  await step.runInto(next, 1, particles, dt)
  console.log(next) // [0.5, 0.5, 2, -2]
  // Restart from the original particle. Only the final state comes back.
  await step.runStepsInto(next, 1, 2, particles, new Float32Array([0.25, 0.125]))
  console.log(next) // [0.75, 0.125, 2, -3]
} finally {
  step.destroy()
}
```

- `auto` selects WebGPU when an adapter and device with sufficient limits are available. Otherwise it selects Wasm and reports the reason. This checks capability, not workload speed. Use `cpu` to skip device discovery or `gpu` to require WebGPU. Download, shader compilation and execution failures propagate to the caller.
- Supply one typed array or DataView per argument in declaration order, using the shader layout on both backends. The generated Wasm loop handles internal padding. Each storage input needs at least `count × elem_stride` bytes. Each uniform needs one value per step. Only the first `count` records are processed. The loader checks lengths, not numeric element types.
- `run(count, ...inputs)` returns a new `Uint8Array`. `runInto(output, count, ...inputs)` returns the original output view. Its backing ArrayBuffer must be unshared. The first `count × kernel.outputStride` bytes must fit and cannot overlap any active input or uniform bytes. Disjoint views of the same buffer work. Swap two buffers between calls when the host needs each intermediate state.
- `runSteps(count, steps, ...inputs)` and `runStepsInto(output, count, steps, ...inputs)` have the same return and overlap rules. The step count must be a positive u32. One step works for any kernel. More than one requires `kernel.canStep`. The first parameter must be a storage input of the exact result type with the same stride and field offsets. The compiler rejects feedback between distinct record types even if they occupy the same number of bytes.
- Each record evolves independently. The previous result replaces the first argument for the next step. All other storage inputs stay fixed. Supply each uniform as its own consecutive series of `steps` values in shader layout, including any padding. The entire active series must be disjoint from the output. Inputs remain unchanged.
- The runner completes all steps for one chunk before starting the next. Wasm alternates two scratch regions. WebGPU submits up to 64 steps at a time and maps the final result once per nonempty chunk. Each step still executes the original kernel. For responsive main-thread work, split long CPU runs into smaller calls and yield between them.
- Await each call before reusing the kernel or changing its arrays. The runner reuses scratch space, divides large jobs into chunks and returns GPU results through readback. A failed job can leave partial results in caller-owned output. Use `bindGPU` or `runStepsGPU` below to keep results on the device.
- For Node or another asset loader, pass Wasm bytes or a compiled module as `wasm`, imports as `imports`, and WGSL text as `wgsl` when needed. Call `destroy()` when finished.

### Choosing a backend by measured cost

For host arrays, `--emit-compute` also writes a separate adaptive module and declaration file. Ship the additional module only when importing it. The original loader and explicit CPU, GPU and capability-based auto modes are unchanged.

```js
import { loadAdaptiveCompute } from "./dist/07_cpu_gpu.compute.auto.mjs"

const simulation = await loadAdaptiveCompute("advance", {
  minGpuCount: 4096,
  maxReadbackBytes: 2 * 1024 * 1024,
})
try {
  const stars = new Float32Array(100003 * 4)
  const updated = await simulation.run(100003, stars, new Float32Array([0.25]))
  console.log(simulation.lastDecision, updated.byteLength)
} finally {
  simulation.destroy()
}
```

- The adaptive instance starts with Wasm. Small jobs and jobs whose output alone exceeds the readback ceiling stay on the CPU. The default minimum is 4,096 elements. The default ceiling imposes no effective limit.
- In each eligible power-of-two count and step bucket, the first call measures CPU and the next tries GPU. Each successful call publishes one output. Subsequent calls track a moving average with weight 0.25 for new samples, a 10% switching margin and a drift probe every 32 observations. Timing covers uploads, dispatch, synchronization and readback. Device acquisition and shader compilation appear in total elapsed time separately from the steady estimate.
- Use `run` or `runSteps` as above. `lastDecision` records backend, reason, prior CPU/GPU estimates (null before measurement), elapsed and kernel-path milliseconds, and readback bytes. An unavailable adapter or unsupported device limits produce an explicit CPU decision. The GPU path copies the active input spans before asynchronous work. The decision reports that cost as `snapshotBytes`. If WebGPU confirms device loss during dispatch, Slime discards the partial result and repeats the operation on Wasm using those spans. The report marks `interrupted` and leaves readback bytes null because the interrupted transfer cannot be measured. Other execution errors propagate. After recovery, call `resetDevice(replacement)` between operations to clear old timing estimates and recalibrate. Omitting the argument requests a new device when the GPU next becomes eligible. Explicit `loadCompute` instances keep their original backend semantics.
- Use this policy only for workloads whose numerical contract permits either implementation. It cannot infer tolerance, predict unseen workloads or select a CPU SIMD width. For device-resident chains keep using the explicit GPU APIs below. [Dispatch](../../apps/dispatch/compute/README.md) measures a full resident search including its reduction.

### Keeping simulation state on the GPU

To draw the results directly, give the loader your renderer's device and bind GPU buffers once. In this example `a` and `b` each hold `count` particles, with 16 bytes per particle. Initialize `a` before the first frame. Use `STORAGE | VERTEX | COPY_DST` for both buffers and `UNIFORM | COPY_DST` for the four-byte time step.

```js
const step = await loadCompute("advance", { backend: "gpu", device })
const forward = step.bindGPU(count, b, a, timeStep)
const backward = step.bindGPU(count, a, b, timeStep)
const dt = new Float32Array(1)

function frame(index, seconds) {
  dt[0] = seconds
  device.queue.writeBuffer(timeStep, 0, dt)
  const encoder = device.createCommandEncoder()
  const pass = encoder.beginComputePass()
  const reverse = index % 2 === 1
  const binding = reverse ? backward : forward
  binding.dispatch(pass)
  pass.end()
  drawParticles(encoder, reverse ? a : b, count)
  device.queue.submit([encoder.finish()])
}
```

`drawParticles` is the application's render pass. It can use the output as its vertex buffer. Each `dispatch` records commands in the supplied compute pass. It makes no host transfer, readback or queue submission. Multiple steps can share one encoder. Queue writes occur before the next submission, so use distinct uniform buffers for different time steps within a single submission.

All buffers must belong to `step.device`. Pass the output first, followed by one buffer per argument in source order. The writable output must be distinct from all inputs. Each binding starts at offset zero. The positive count must fit the buffers, device binding limits and a single dispatch. A binding owns a fixed count uniform. Create another binding for a different count or different buffers.

After submitting the final commands, call `forward.destroy()`, `backward.destroy()` and `step.destroy()`. Destroying a kernel also invalidates its remaining bindings. The caller owns any supplied device and all supplied buffers. A loader-created device lives until the kernel is destroyed. On CPU, `step.device` is null and `bindGPU` throws.

### Replaying a sequence on the GPU

If you already have the controls, `runStepsGPU` submits the sequence and returns the GPU buffer holding the final state. It never downloads particles. The example uses the same particle kernel, buffers and device as above. Start with the latest particles in `a`.

```js
const times = new Float32Array([0.25, 0.125, 0.0625])
const final = await step.runStepsGPU(count, times.length, a, b, times)
const encoder = device.createCommandEncoder()
drawParticles(encoder, final, count)
device.queue.submit([encoder.finish()])
```

- The signature is `runStepsGPU(count, steps, state, alternate, ...remainingInputs)`. A live GPU kernel with `canStep` is required. Both counts are positive integers, the step count must fit u32 and the full record count must fit a single dispatch.
- Both state buffers must have `STORAGE` usage and may be overwritten. The result is `alternate` for odd steps and `state` for even steps. As with `bindGPU`, only live fields have defined results. Additional storage inputs are read-only GPU buffers. Neither state buffer may alias the other or any fixed input.
- Supply each uniform as a host view containing consecutive values, one per step. Arguments after the two buffers follow declaration order, excluding the first parameter. All GPU buffers must belong to the runner's device. The application retains ownership.
- Each batch executes at most 64 dispatches in one pass. The runner allocates a four-byte count buffer and at most 64 slots per uniform. Each slot has its own buffer so later queue writes cannot change earlier controls. These resources are released after the call. Driver allocation overhead can exceed the requested byte counts.
- Wait for completion before mutating controls or reusing the runner and buffers. A failure can leave intermediate state in either buffer. To tolerate device loss, retain a separate checkpoint and input log as in [Orbit](../../apps/orbit/README.md#device-loss-and-recovery).

Run `cargo test -p slime-cli --test web_compute` for bounds, fallback and Wasm ABI coverage. Set `SLIME_TEST_CHROME` to a Chrome executable to additionally require WebGPU execution. The browser test alternates two resident buffers for three steps, submits once, then reads back the result to check live records and untouched tail bytes. It also checks a 130-step resident sequence with two changing uniforms, a fixed storage input, odd and even destinations, and rejected aliasing.

## 2. Static `@gpu` Subset Validation

Before Naga lowering, `slime-mir` and `slime-gpu` enforce:
1. **Purity & `@no_alloc`:** Empty `uses { }` (`E_GPU_EFFECT`), zero allocations (`E_ALLOC_IN_NO_ALLOC`), no `print`/`println` (direct or transitive, including via inherent, associated, or trait impl methods; `E_GPU_EFFECT`), and no `extern "c"` calls.
2. **DAG call graph:** Direct or mutual recursion is forbidden (`E_GPU_RECURSION`).
3. **Legal types (`E_GPU_ILLEGAL_TYPE` / `E0510`):** `bool`, `i32`, `u32`, `f32`, `vec2/3/4*`, `mat2/3/4`, `[T; N]`, legal `@copy` structs, `@storage` slices/`gpu_buf<T>`/`gpu_columns<T>`, and opaque handles (`texture2d<f32>`, `texturecube<f32>`, `depth_texture2d`, `sampler`, `comparison_sampler`) restricted to `@binding(group, slot)` parameters (`E0330`). Rejects `String`, `Vec`, `Map`, `Set`, `table`, `columns`, `usize`/`isize`, `i64`/`u64`/`f64`, closures, and non-POD enums.
4. **Stage interfaces:** Vertex `@location(n)` outputs must match fragment `@location(n)` inputs. Fragment-only ops (`discard`, `dpdx`/`dpdy`/`fwidth`, implicit-derivative `sample`) are rejected in vertex/compute stages and helpers reachable from them.
5. **Backend limits:** Duplicate entry names, binding slots (`group 0..=3`, `slot 0..=999`, `E0215`), workgroup sizes, and buffer alignments validate against WebGPU baseline limits.

### Resource slots and derivative diagnostics

Each entry point has its own `@binding(group, slot)` assignments. Two fragment passes can use `scene` and `other` at `@binding(0, 0)` in the same module. A single entry cannot declare two resources at that slot (`E0331`) or reach both through helpers. When reusing a resource name across entries, keep its type, access and binding identical.

A vertex and fragment pair in one render pipeline share a bind group layout. Give different resources different slots in that pair. To share one buffer across both stages, use the same parameter name, type, access and binding. The manifest lists the emitted WGSL entry names using each uniform, storage buffer, texture and sampler in `entries`. Hosts should select bindings for the active pipeline. Rust hosts can call `buffer_layout_for_entry(source_name, group, slot)` to resolve a reused buffer slot.

`E_GPU_DIVERGENT_DERIVATIVE` highlights the offending `sample`, `dpdx`, `dpdy` or `fwidth` call, including calls inside helpers. Compute derivatives before branching. For a texture lookup that must stay in a branch, supply an explicit level with `sample_level` or calculate gradients before the branch and pass them to `sample_grad`.

---

## 3. Workgroup Memory, Barrier Uniformity & Buffer Exclusivity

- **`@workgroup_var var tile: [T; N]`** allocates workgroup-shared memory lowered to `var<workgroup>` (WGSL), `threadgroup` (MSL), `groupshared` (HLSL), and SPIR-V Workgroup storage.
- **`Gpu.workgroup_barrier()`** synchronizes all invocations in the workgroup. Pre-Naga uniformity analysis rejects divergent barriers (**`E_GPU_DIVERGENT_BARRIER`**) and divergent fragment derivatives (`dpdx`/`dpdy`/`fwidth`/implicit `sample`, **`E_GPU_DIVERGENT_DERIVATIVE`**) with exact `.slime` line spans and fix hints.
- **`slime gpu cost <file|pkg> [--json]`** estimates per-pass GPU memory bandwidth, ALU/texture cost, bottlenecks, and savings offline.
- **GPU buffer exclusivity (`gpu_buf<T>`, `gpu_columns<T>`):** Dispatch encoders track `@storage(read)` vs `@storage(read_write)` access across arguments under the Law of Exclusivity. Passing the same buffer or overlapping `cols.project(...)` columns (directly, via local aliases, or when `@uniform` precedes `@storage`) where any binding is `@storage(read_write)` fails with **`E_GPU_BINDING_ALIAS`**. Disjoint projections and disjoint byte spans compile cleanly and drive automatic pipeline barriers (RAW/WAR/WAW) and dirty-column upload masks. Control-flow branches (`if`/`else`, `match`) isolate hazards so mutually exclusive branches do not bleed into one another.
- **Device buffer ownership lifecycle (`slime_gpu::GpuResourceTracker`):** Tracks generational `DeviceBufferHandle`s, `DeviceEpoch`s, multi-queue `FenceToken`s, command encoders, submissions, staging uploads/readbacks, exclusive/shared host mappings, cancellation, device loss, and memory budgets:
  - **`E_GPU_IN_FLIGHT`:** Host writes/reads/maps before completion, overlapping retiring cancelled submissions, or unordered cross-queue writable conflicts. `legal_cpu_mutation_point(handle, span)` reports the exact blocking fences, retiring cancelled submissions, open encoders, and active host maps.
  - **`E_GPU_HOST_MAP`:** Overlapping host mappings (write+any), direct host mutation while mapped, GPU access overlapping an active conflicting map, or writing through a read-only map.
  - **`E_GPU_STALE_HANDLE`:** Use of released, freed, double-unmapped, double-released, consumed, or wrong-generation handles. Reused pool slots strictly bump their generation (never wrapping).
  - **`E_GPU_ABANDONED_GENERATION`:** Readbacks, waits, or late fence completion callbacks referencing cancelled submissions or prior device epochs. Cancelled fence history collapses into merged inclusive intervals (`O(1)` for contiguous cancels).
  - **`E_GPU_DEVICE_LOST`:** Operations against a lost device epoch before `recover_device()` advances to a fresh epoch.
  - **`E_GPU_OOM`:** Allocations exceeding `budget_bytes` (including buffers retained by active consumers or retiring cancelled submissions) or exhausted handle/generation counters.
  - **Release after last real consumer:** `release_buffer(handle)` immediately invalidates the caller handle while retaining physical bytes until every active encoder, submission (in-flight or retiring cancelled), host map, and live readback finishes. Disjoint byte spans and disjoint SoA columns run concurrently on one queue or across queues.

```slime,compile_fail(E_GPU_DIVERGENT_BARRIER)
@gpu(compute)
@workgroup_size(64)
fn bad_barrier(
    @builtin(local_invocation_id) lid: vec3u,
    @storage(read_write) out: gpu_buf<f32>,
) {
    @workgroup_var var tile: [f32; 64]
    let li = lid.x
    if li < 32u32 {
        tile[li] = 1.0f32
        Gpu.workgroup_barrier()
    }
    out[li] = tile[li]
}
```

```slime,compile_fail(E_GPU_BINDING_ALIAS)
@gpu(compute)
@workgroup_size(64)
fn copy_buf(
    @builtin(global_invocation_id) gid: vec3u,
    @storage(read) src: gpu_buf<f32>,
    @storage(read_write) dst: gpu_buf<f32>,
) {
    let i = gid.x
    dst[i] = src[i]
}

fn bad_dispatch(buf: gpu_buf<f32>) uses { Gpu } {
    Gpu.dispatch(copy_buf, [1u32, 1u32, 1u32], buf, buf)
}
```

---

## 4. Zero-Copy SoA Column Pruning

Both `table<T>` and `columns<T>` bind directly to `Gpu.draw_instanced` and `@gpu(compute)`:
1. **Automatic column pruning:** Unused fields (e.g., `vel` unread in `particle_vert`) are omitted from vertex/storage uploads.
2. **Exact layout manifests:** `slime inspect draw <file>` and `slime explain codegen <file> --fn <NAME> --target gpu` report active/pruned columns, logical vs aligned bytes, bindings, and Naga shader sizes.

```slime
@copy
struct Camera { view_proj: mat4 }

@copy
struct Particle { pos: vec2, vel: vec2, color: vec4 }

@copy
struct Varying { @builtin(position) clip: vec4, @location(0) color: vec4 }

@gpu(vertex)
fn vert(p: Particle, @uniform cam: Camera) -> Varying {
    Varying { clip: cam.view_proj * vec4(p.pos, 0.0, 1.0), color: p.color }
}

@gpu(fragment)
fn frag(v: Varying) -> @location(0) vec4 { v.color }

fn render(particles: columns<Particle>, cam: Camera) uses { Gpu } {
    Gpu.draw_instanced(vert, frag, particles, cam)
}
```

---

## 5. `std140` & `std430` Layouts

| Type | Size (B) | `std140` (`@uniform`) Align | `std430` (`@storage`) Align |
| :--- | :--- | :--- | :--- |
| `i32`, `u32`, `f32` | 4 | 4 | 4 |
| `vec2`, `vec2i`, `vec2u` | 8 | 8 | 8 |
| `vec3`, `vec3i`, `vec3u` | 12 | 16 | 16 |
| `vec4`, `vec4i`, `vec4u` | 16 | 16 | 16 |
| `mat2` | 16 (`std430`) / 32 (`std140`) | 16 / col | 8 / col |
| `mat3` / `mat4` | 48 / 64 | 16 / col | 16 / col |
| `struct S` | rounded to align | `round_up(max_align, 16)` | `max_align` |
| `[T; N]` | `N * stride` | `round_up(elem_size, max(elem_align, 16))` | `round_up(elem_size, elem_align)` |

Verify exact offsets with `slime inspect layout <file> --type <T>`. Individual SoA columns are always densely packed with zero inter-field padding.

---

## 6. Naga Pipeline, `slime-vm` Oracle & Determinism

1. `slime-mir` validates purity, `@no_alloc`, types, workgroup barriers, and binding exclusivity.
2. `slime-gpu` emits `naga::Module` IR and gates every shader through `naga::valid::Validator` before writing WGSL, SPIR-V, MSL, and HLSL.
3. **`slime-vm` `@gpu` oracle (`slime test <file|pkg> --gpu-oracle`):** Executes `@gpu(vertex|fragment|compute)` entry points across workgroup grids inside `slime-vm` using deterministic access epochs to catch `@workgroup_var` and `@storage(read_write)` data races, cross-checking Metal/WebGPU/Vulkan readbacks within declared ULP tolerances.
4. Shaders run under the **Presentation** determinism profile. Any GPU readback fed back into `@step` state must be recorded as an input on `Tape<I>`.

---

## 7. Typed Compute Graph & MIR-to-GPU Lowering (v0.1.0 / G01)

Explicit Slime pipeline compositions lower to a versioned compute graph (`slime_mir::graph::ComputeGraph`) through `slime_lower::compute_graph`:

- **Operators:** `Map`, `Zip`, `Filter` (stable compaction via exclusive prefix scan), `PrefixScan` (inclusive/exclusive, built-in or custom pure callback), `Reduce`, `Scatter` (`ErrorOnDuplicate`, `KeepFirst`, `KeepLast`, `Sum`, `Min`, `Max`), and `RenderConsumer`.
- **Per-node contracts:** `shape`, `layout`, `access` (buffer id, version, optional projected SoA column), `numeric` (`FloatContract`, `RoundingMode`, `OverflowPolicy`, `allow_emulated_64`, `require_native_64`), `ordering`, `traps`, `purity`, and `lifetime`.
- **Validation before device selection:** `validate_compute_graph` and `select_device` run transitive callback purity closure first (including callbacks attributed to other packages via `fn_packages`), rejecting hidden effects (`E_GRAPH_EFFECT`), intra-step cycles without a `StepBoundary` (`E_GRAPH_CYCLE`), unordered races (`E_GRAPH_RACE`), intra-node mutable aliases (`E_GRAPH_ALIAS`), unsupported numeric policies (`E_GRAPH_NUMERIC`), shape mismatches (`E_GRAPH_SHAPE`), capacity overflows (`E_GRAPH_CAPACITY`), and escaping transient buffers (`E_GRAPH_LIFETIME`) with source spans before any device is considered.
- **Deterministic scalar executor:** `slime_vm::compute_graph::execute_compute_graph` executes validated graphs in topological order per step, chunking oversized inputs across `max_chunk_elements`, crossing `StepBoundary` carries, propagating traps, and rasterizing `RenderConsumer` outputs.

Normal Slime functions lower from typed CFG MIR (`slime_mir::Module`) through `slime_lower::gpu_from_mir::lower_mir_fn_to_gpu`:

- **Supported constructs:** structs, tagged enums (`{ tag: u32, variant_payloads... }`), `match`, monomorphized generics, compile-time-known closures (specialized per call site), fixed arrays, loops (arbitrary CFG lowered to structured `loop` dispatcher), mutable `self` borrows, and all numeric types.
- **64-bit software emulation:** On targets lacking hardware 64-bit support (`GpuTargetProfile::portable_emulated_64`), `i64`, `u64`, and IEEE-754 binary64 `f64` lower to `vec2<u32>` (`x = lo`, `y = hi`) backed by pure 32-bit helpers emitted into `GpuModule` (preserving IEEE-754 subnormals, signed zeroes, single-rounded `u64_to_f32`, exponent-scaled `f64_sqrt`, and trap-free saturating `f64_to_i64`/`f64_to_u64` on `NaN`/out-of-range under the Presentation profile).
- **Check-time refusal:** Unsupported ops, capabilities, host I/O, heap allocation, recursion, or missing chip features fail at check time with `line`, `column`, and `missing_feature` (for example `host_io`, `heap_allocation`, `native_i64`, `native_f64`, `recursion`).
- **Build invariant:** Every kernel accepted by the check compiles through Naga to WGSL, SPIR-V, MSL, and HLSL.
- **Cross-stage note:** Single-file compilation via `compile_pipeline_from_source` produces a `CompiledPipeline` containing both a validated `ComputeGraph` and a `CompiledGpuBundle`. Multi-vendor physical GPU validation (beyond Apple Metal) remains tracked separately.

---

## 8. Interchangeable Native & Browser Execution (v0.1.0 / G06)

G06 ships interchangeable physical Metal, Vulkan, D3D12, and browser WebGPU execution behind `slime_gpu::backend::GpuBackendDriver` and `GpuExecutionSession<D>` (backed by `GpuResourceTracker`), preserving WebGL2 GLSL ES 3.00 graphics export and adding direct NVPTX emission (`slime_gpu::ptx::emit_ptx`):

- **Checked capability & fallback contract (`slime_gpu::capabilities`):** `GpuFeatureFlags` covers `subgroups`, `subgroup_ballot`, `subgroup_arithmetic`, `subgroup_shuffle`, `storage_atomics_u32`, `storage_atomics_i32`, `storage_atomics_f32`, `half_float`, `storage_textures`, `matrix_units`, `indirect_dispatch`, `async_readback`, `timestamp_query`, `multi_queue`, `float64`, and `int64`. Missing **required** features fail explicitly with **`E_GPU_UNSUPPORTED`**; missing **optional** features record an explicit named `FeatureFallback` (for example `workgroup_tree`, `f32_quantized_to_f16`, `tiled_f32_matmul`, `linear_storage_buffer`, `single_queue_fifo`, `synchronous_readback`, `host_computed_dispatch`, `no_hardware_timestamps`). Silent CPU fallbacks are forbidden.
- **Static compute data-race prover (`slime_gpu::race_check`):** `validate_gpu_module` runs `validate_compute_races` on every `@gpu(compute)` entry point using the same exclusivity principles as CPU tasks. Cross-lane `@workgroup_var` RAW/WAR/WAW hazards (including distinct single-lane guards and loop back-edges), colliding or data-dependent non-atomic `@storage(read_write)` writes and WAW overlaps, unguarded `TextureStore` coordinates or `MatrixUnitMulAdd` writes, non-uniform XOR swap partners, racy helper callees, and mixed atomic/non-atomic access fail with **`E_GPU_DATA_RACE`**. `slime-vm`'s dynamic lockstep oracle calls `validate_gpu_module_structural` so oracle regression tests still exercise runtime race detection.
- **Reflection, integrity & SHA-256 provenance (`slime_gpu::reflection`, `slime_gpu::hash`):** `validate_bundle_reflection` checks WGSL re-parse & entry counts, SPIR-V header (magic, version 1.0–1.6, zero schema word, ID bounds)/opcode framing/exact entry-point set equality, comment-stripped MSL/HLSL function declarations and safe-math invariants, optional WebGL2 GLSL ES 3.00 outputs, and optional PTX `.version`/`.target`/`.address_size 64`/entry headers, returning deterministic FIPS 180-4 SHA-256 hashes over typed manifests (`elem_type` included) and every emitted artifact with RFC 8259 JSON escaping. Tampering or backend mismatch fails with **`E_GPU_SHADER_INVALID`**.
- **Direct native driver runtimes (`runtime/slime-rt-gpu/`):** Small zero-dependency runtimes (`slime_gpu_metal.m`, `slime_gpu_vulkan.c`, `slime_gpu_d3d12.c`) speak the line-oriented `slime_gpu_rt.h` protocol over stdio pipes, keeping `slime-gpu` free of `unsafe` and extra Cargo dependencies.
  - **Metal (`slime_gpu_metal.m`):** Multi-queue execution with per-queue monotonic `MTLEvent` fences, reflection-driven `setThreadgroupMemoryLength`, indirect dispatch, async `POLL`/`WAIT`, `GPUStartTime`/`GPUEndTime` timestamps, writable 2D storage textures, offscreen `RENDER_QUAD` RGBA8 passes, fault injection (`E_GPU_QUEUE_FAULT`), device loss (`E_GPU_DEVICE_LOST`), and epoch-bumping `RECOVER`.
  - **Vulkan (`slime_gpu_vulkan.c`):** Direct SPIR-V 1.3 execution with SPIR-V binding descriptor-class detection (`StorageBuffer` vs `UniformBuffer`), `vkCmdDispatchIndirect`, query-pool timestamps, fault/loss/recovery, honest `device_class` reporting (`DISCRETE_GPU` / `INTEGRATED_GPU` / `VIRTUAL_GPU` / `CPU`), per-bit subgroup feature probing (`BASIC`/`ARITHMETIC`/`BALLOT`/`SHUFFLE`), conditional `VkPhysicalDeviceVulkan12Features.shaderFloat16` enablement, strict limit checks (`nbufs <= 16`, `nwaits <= 64`, `qidx < max_queues`, `ntexs == 0`), and `vkMapMemory`/`vkWaitForFences` error checks (never advertising unimplemented `storage_textures`). Hosts without Vulkan headers return explicit `E_GPU_UNSUPPORTED`.
  - **D3D12 (`slime_gpu_d3d12.c`):** Windows adapter probe/init path; non-Windows hosts return explicit `E_GPU_UNSUPPORTED`.
- **Direct NVPTX & Naga backend notes:**
  - `slime_gpu::ptx::emit_ptx` validates `sm_XX[a]` targets and emits NVPTX ISA 8.0 text directly from `GpuModule` IR (native `.f16` `0Hxxxx` literals, atomics, barriers, 5-stage `shfl.sync` warp reductions/scans, loop `break`/`continue` labels, and shared memory), returning explicit **`E_GPU_UNSUPPORTED`** for unimplemented constructs (`TextureStore`, `MatrixUnitMulAdd`, `Field`, `VectorCompose`, and unsupported math intrinsics) rather than emitting stub comments.
  - For Naga 24 gaps: `AtomicCompareExchangeWeakResult` uses `generate_predeclared_type` parameterized by `Scalar::I32`/`Scalar::U32` so MSL emits `naga_atomic_compare_exchange_weak_explicit`; HLSL lowers `CompareExchange` via typed `_slime_cas_cmp_*` temporaries rewritten with balanced argument parsing to `InterlockedCompareExchange`; WGSL prepends `enable subgroups;` only when comment-stripped `@builtin(subgroup_*)` or word-bounded subgroup calls appear (stripped only when re-parsing with Naga 24's WGSL parser); `GpuScalar::F16` promotes to `f32` (stride >= 4) in Naga portable fallback while emitting `MathFunction::QuantizeToF16` on loads, arithmetic, casts, and stores (native `.f16` 2-byte scalar in direct PTX); `GpuStmt::MatrixUnitMulAdd` lowers to a portable tiled `f32` multiply-accumulate fallback via Naga while Metal hardware supports `simdgroup_float8x8` natively.
  - `CompileOptions` exposes `msl_zero_init_workgroup` and `msl_force_loop_bounding` (both `true` by default) so verified kernels that initialize all workgroup slots and use bounded loops can opt out of prologue zeroing and `LOOP_IS_BOUNDED` volatile checks.
- **New diagnostics:** `E_GPU_DATA_RACE`, `E_GPU_UNSUPPORTED`, `E_GPU_QUEUE_FAULT`, and `E_GPU_SHADER_INVALID` are registered in `slime explain`.
