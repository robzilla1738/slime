# Slime Specification — 03 · CPU and GPU Shaders (v0.5)

Slime keeps GPU compute explicit and hardware-sympathetic while making CPU/GPU data hazards impossible in safe code. Pure, `@no_alloc` functions compile through **Naga 24** to **WGSL** (WebGPU), **SPIR-V 1.3** (Vulkan), **MSL 2.1** (Metal), and **HLSL SM 6.0** (Direct3D 12), sharing `@copy` structs, math helpers, and `table<T>`/`columns<T>` layouts with CPU code.

---

## 1. Shader Entry Points

| Annotation | Stage | Key Attributes / Inputs | Output |
| :--- | :--- | :--- | :--- |
| `@gpu(vertex)` | Vertex | Per-instance structs or `@location(n)`, `@builtin(vertex_index \| instance_index)`, `@uniform`, `@storage(read)` | Struct with `@builtin(position)` + `@location(n)` varyings |
| `@gpu(fragment)` | Fragment | Matching varying struct, `@builtin(position \| front_facing)`, `@uniform`, `@storage(read)` | `@location(0) vec4` or color-target struct |
| `@gpu(compute)` | Compute | `@workgroup_size(x, y, z)` (shorthand `(x)`), `@builtin(global_invocation_id \| local_invocation_id \| workgroup_id)`, `@uniform`, `@storage(read \| read_write)` (`[T]`, `gpu_buf<T>`, `gpu_columns<T>`) | `()` |
| `@cpu_gpu` | Dual kernel | Same body lowered as `[64, 1, 1]` compute shader and CPU slice/`columns<T>` kernel | `()` |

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

## 2. Static `@gpu` Subset Validation

Before Naga lowering, `slime-mir` and `slime-gpu` enforce:
1. **Purity & `@no_alloc`:** Empty `uses { }` (`E_GPU_EFFECT`), zero allocations (`E_ALLOC_IN_NO_ALLOC`), no `print`/`println` (direct or transitive, including via inherent, associated, or trait impl methods; `E_GPU_EFFECT`), and no `extern "c"` calls.
2. **DAG call graph:** Direct or mutual recursion is forbidden (`E_GPU_RECURSION`).
3. **Legal types (`E_GPU_ILLEGAL_TYPE` / `E0510`):** `bool`, `i32`, `u32`, `f32`, `vec2/3/4*`, `mat2/3/4`, `[T; N]`, legal `@copy` structs, `@storage` slices/`gpu_buf<T>`/`gpu_columns<T>`, and opaque handles (`texture2d<f32>`, `texturecube<f32>`, `depth_texture2d`, `sampler`, `comparison_sampler`) restricted to `@binding(group, slot)` parameters (`E0330`). Rejects `String`, `Vec`, `Map`, `Set`, `table`, `columns`, `usize`/`isize`, `i64`/`u64`/`f64`, closures, and non-POD enums.
4. **Stage interfaces:** Vertex `@location(n)` outputs must match fragment `@location(n)` inputs. Fragment-only ops (`discard`, `dpdx`/`dpdy`/`fwidth`, implicit-derivative `sample`) are rejected in vertex/compute stages and helpers reachable from them.
5. **Backend limits:** Duplicate entry names, binding slots (`group 0..=3`, `slot 0..=999`, `E0215`), workgroup sizes, and buffer alignments validate against WebGPU baseline limits.

---

## 3. Workgroup Memory, Barrier Uniformity & Buffer Exclusivity

- **`@workgroup_var var tile: [T; N]`** allocates workgroup-shared memory lowered to `var<workgroup>` (WGSL), `threadgroup` (MSL), `groupshared` (HLSL), and SPIR-V Workgroup storage.
- **`Gpu.workgroup_barrier()`** synchronizes all invocations in the workgroup. Pre-Naga uniformity analysis rejects divergent barriers (**`E_GPU_DIVERGENT_BARRIER`**) and divergent fragment derivatives (`dpdx`/`dpdy`/`fwidth`/implicit `sample`, **`E_GPU_DIVERGENT_DERIVATIVE`**) with exact `.slime` line spans and fix hints.
- **`slime gpu cost <file|pkg> [--json]`** estimates per-pass GPU memory bandwidth, ALU/texture cost, bottlenecks, and savings offline.
- **GPU buffer exclusivity (`gpu_buf<T>`, `gpu_columns<T>`):** Dispatch encoders track `@storage(read)` vs `@storage(read_write)` access across arguments under the Law of Exclusivity. Passing the same buffer or overlapping `cols.project(...)` columns where any binding is `@storage(read_write)` fails with **`E_GPU_BINDING_ALIAS`**. Disjoint projections compile cleanly and drive automatic pipeline barriers (RAW/WAR/WAW) and dirty-column upload masks.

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
