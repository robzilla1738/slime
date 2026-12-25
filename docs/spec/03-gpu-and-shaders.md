# Slime specification — 03 · CPU and GPU shaders

For v0.3, use [typed resources and explicit bindings](../v0.3-gpu-resources.md)
for textures, samplers and depth comparison. The [Apex Vela port](../v0.3-apex-comparison.md)
demonstrates the API. Target generation, validation and physical execution
have [separate evidence](../v0.3-shader-validation.md).

Slime compiles pure, `@no_alloc` functions directly into GPU shaders via **Naga IR**, outputting **WGSL** (WebGPU), **SPIR-V** (Vulkan), **MSL** (Metal), and **HLSL** (Direct3D 12). Host CPU code and GPU shader code live in the same `.slime` module, share exact struct definitions and pure helper functions, and bind `table<T>` SoA columns directly with compile-time verified layouts.

---

## 1. Shader Entry Points

Shader stages are ordinary Slime functions annotated with `@gpu(...)`:

| Annotation | Stage | Typical Inputs | Typical Output |
| :--- | :--- | :--- | :--- |
| `@gpu(vertex)` | Vertex | Per-vertex / per-instance structs or `@location(n)`, `@builtin(vertex_index \| instance_index)`, `@uniform`, `@storage(read)` | Struct with `@builtin(position)` + `@location(n)` varyings (or `-> @builtin(position) vec4`) |
| `@gpu(fragment)` | Fragment | Varying struct matching vertex output (or `@location(n)` params), `@builtin(position \| front_facing)`, `@uniform`, `@storage(read)` | `-> @location(0) vec4` or struct of `@location(n)` color targets |
| `@gpu(compute)` | Compute | `@workgroup_size(x, y, z)` (shorthand `@workgroup_size(x)` sets `y=1, z=1`), `@builtin(global_invocation_id \| local_invocation_id \| workgroup_id)`, `@uniform`, `@storage(read \| read_write)` | `()` |

### 1.1 Shared Structs & Pure Helper Functions
Any `@copy` struct containing only GPU-legal types and any pure `@no_alloc` helper function whose entire transitive call graph satisfies the `@gpu` subset can be called from **both** CPU and GPU code without duplication:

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

/// Legal on both CPU and GPU.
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
    let corners = [
        vec2(-1.0, -1.0),
        vec2(1.0, -1.0),
        vec2(-1.0, 1.0),
        vec2(1.0, 1.0),
    ]
    let uv = corners[vi % 4u32]
    let world_pos = p.pos + uv * 4.0
    ParticleVarying {
        clip_pos: cam.view_proj * vec4(world_pos, 0.0, 1.0),
        uv,
        color: fade_color(p.color, clamp(p.life, 0.0, 1.0)),
    }
}

@gpu(fragment)
fn particle_frag(input: ParticleVarying) -> @location(0) vec4 {
    let falloff = clamp(1.0 - input.uv.len_sq(), 0.0, 1.0)
    fade_color(input.color, falloff)
}
```

### 1.2 Compute Shaders
```slime
@copy
struct SimUniform {
    dt: f32,
    count: u32,
}

@gpu(compute)
@workgroup_size(64, 1, 1)
fn integrate_particles(
    @builtin(global_invocation_id) gid: vec3u,
    @uniform cfg: SimUniform,
    @storage(read_write) pos: [vec2],
    @storage(read) vel: [vec2],
) {
    let i = gid.x
    if i >= cfg.count { return }
    pos[i] = pos[i] + vel[i] * cfg.dt
}
```

---

## 2. The `@gpu` Subset (Static Validation)

Before emitting Naga IR, `slime-mir`'s `@gpu` validator checks every entry point and its transitive call graph. Violations are reported at the exact offending expression:

1. **Purity & `@no_alloc`:** Implicitly requires `@no_alloc` and empty `needs { }` capability set. Cannot access `Fs`, `Net`, `Audio`, `Clock`, `Input`, or `extern "c"` functions.
2. **No recursion:** Direct or mutual recursion is forbidden (call graph must be a DAG).
3. **Legal types only:**
   - Allowed: `bool`, `i32`, `u32`, `f32`, `vec2/3/4`, `vec2i/3i/4i`, `vec2u/3u/4u`, `mat2/3/4`, fixed arrays `[T; N]`, `@copy` structs composed of legal types, `[T]` slices in `@storage` parameters, and opaque resource handles (`texture2d<f32>`, `texturecube<f32>`, `depth_texture2d`, `sampler`, `comparison_sampler`) **only** as `@binding(group, slot)` globals or immutable helper parameters.
   - Rejected: `String`, `Vec<T>`, `Map<K, V>`, `Set<T>`, `table<T>` as a whole value (bind columns/row views instead), `Id<T>` inside GPU arithmetic unless converted to `u32`, `i8`/`i16`/`u8`/`u16`/`i64`/`u64`/`f64` (unless target feature enabled in future specs), `usize`/`isize`, closures, non-POD enums, and resource handles in locals, return types, `@location` IO, structs, or mutable helper parameters.
4. **Stage interface & fragment-only operations:** `Gpu.draw_instanced(vert, frag, ...)` statically verifies that `vert`'s output `@location(n)` types match `frag`'s input `@location(n)` types exactly. `slime-gpu` rejects duplicate entry-point names, enforces per-entry resource binding limits, and rejects `discard`, `dpdx`/`dpdy`/`fwidth`, and implicit-derivative `sample` (`GpuSampleMode::Auto`) in vertex/compute entry points and any helper transitively reachable from them (`3aca6ff`).
5. **Refinements & bounds:** Dynamic array/storage indexing is bounds-checked or clamped according to target validation rules; `where` predicates that fail static proof inside `@gpu` produce a compile-time diagnostic or explicit branch guard (no unwinding/panic stack inside shaders).
6. **Backend limits:** Checks workgroup size limits, uniform/storage binding counts, sampled texture/sampler counts, and buffer alignment per entry point against target WebGPU baseline limits.

---

## 3. Zero-Copy SoA `table<T>` Column Views

Because `table<T>` already stores every field of `T` in separate contiguous dense arrays (columns), binding a CPU table to a vertex or compute shader requires **no AoS-to-SoA transpose and no manual vertex attribute descriptor boilerplate**:

```slime
Gpu.draw_instanced(particle_vert, particle_frag, world.particles, world.camera)
```

What the compiler generates automatically:
1. **Column pruning:** Inspects which fields of `Particle` `particle_vert` actually reads (e.g., if `vel` is unused in the shader, `vel[]` is **never uploaded**).
2. **Binding layout:** Generates exact vertex-buffer-per-column (or storage-buffer-per-column) descriptors, byte strides, shader offsets, and bind group layouts.
3. **Upload accounting:** Reports exact logical vs. physical upload bytes (accounting for alignment/staging padding) in `slime inspect draw`:
   - Example: 100,000 particles reading only `pos: vec2` (8 B) + `color: vec4` (16 B) = **2.4 MB** logical data. If only `pos` changed since the last upload, the dirty column update is **0.8 MB**.
4. **Direct binding vs. staging:** On unified memory or WebGPU `writeBuffer`, columns upload directly without interleaved CPU copies. For compute-heavy simulations, explicit GPU-resident buffers avoid CPU round-trips entirely.

---

## 4. std140 & std430 Layout Rules

Slime computes exact field offsets, padding, array strides, and total sizes at compile time—never relying on C compiler heuristics:

| Type | Size (bytes) | `std140` (`@uniform`) Align | `std430` (`@storage`) Align |
| :--- | :--- | :--- | :--- |
| `i32`, `u32`, `f32` | 4 | 4 | 4 |
| `vec2`, `vec2i`, `vec2u` | 8 | 8 | 8 |
| `vec3`, `vec3i`, `vec3u` | 12 | 16 | 16 |
| `vec4`, `vec4i`, `vec4u` | 16 | 16 | 16 |
| `mat2` (2×`vec2`) | 16 (`std430`) / 32 (`std140`) | 16 per col | 8 per col |
| `mat3` (3×`vec3`) | 48 | 16 per col | 16 per col |
| `mat4` (4×`vec4`) | 64 | 16 per col | 16 per col |
| `struct S` | rounded up to align | `round_up(max_field_align, 16)` | `max_field_align` |
| `[T; N]` | `N * stride` | `stride = round_up(elem_size, max(elem_align, 16))` | `stride = round_up(elem_size, elem_align)` |

Rules:
- `@uniform` structs **must** satisfy `std140` alignment (in particular, total struct size and array element stride are multiples of 16 bytes; avoid raw `vec3` followed by `f32` ambiguity without checking layout—or inspect via `slime inspect layout TypeName`).
- `@storage` buffers satisfy `std430` rules (tighter packing for scalars and `vec2` arrays; `vec3` still aligns to 16 bytes).
- Individual SoA table columns (`[vec2]`, `[vec4]`, `[f32]`) are **always densely packed** with zero inter-field padding between unrelated columns!
- Compile-time layout assertions ensure host serialization bytes match Naga's generated buffer layout bit-for-bit.

---

## 5. Lowering Pipeline (MIR → Naga IR → Backends)

1. **`slime-mir` `@gpu` pass:** Validates purity, `@no_alloc`, DAG call graph, legal types, stage interfaces, and computes `std140`/`std430` layouts.
2. **`slime-gpu` Naga emitter:** Lowers validated `@gpu` MIR 1:1 into a `naga::Module` (preserving expressions, bindings, types, and entry points).
3. **Mandatory Naga validation gate:** Every shader runs through `naga::valid::Validator` before backend emission—catching any invariant gap before a driver ever sees the shader.
4. **Target emission (separate from validation/execution — see [v0.3-platforms.md](../v0.3-platforms.md)):**
   - Web / Browser (`--target web`): **WGSL** (WebGPU, with Canvas 2D / CSS fallback where implemented per app).
   - Native Linux / Windows / Android: **SPIR-V** (Vulkan).
   - macOS / iOS: **MSL** (Metal, with per-entry packed buffer/texture/sampler slots emitted in the binding manifest).
   - Windows DX12: **HLSL** (Shader Model 5.1 emitted; offline validated against DXC SM 6.0 profiles).
5. **Live shader hot-swap (`slime dev`):** Editing a `@gpu` function recompiles only the affected shader pipeline and re-renders the **current frozen simulation state** without resetting or rerunning physics. If validation fails, the last working pipeline remains active and the diagnostic points to the exact `.slime` expression.

---

## 6. Determinism & GPU Readbacks

- Floating-point shaders execute under the **Presentation** determinism profile (minor ULP/rounding differences across GPU vendors are permitted and compared with declared tolerances in visual tests).
- A GPU compute readback that feeds back into `@step` simulation state **must** either be recorded as an explicit input on the `Tape<I>` or remain behind a validated deterministic path.
