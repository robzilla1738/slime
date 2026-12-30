# 6. Unified CPU+GPU shaders and shipping small binaries

Pure `@no_alloc` functions annotated with `@gpu(vertex)`, `@gpu(fragment)`, or `@gpu(compute)` compile through Naga to **WGSL** (WebGPU), **MSL** (Metal), **HLSL** (Direct3D 12), and **SPIR-V** (Vulkan) while sharing structs directly with CPU code.

## A minimal CPU + GPU shader pair

```slime,run
@copy
pub struct Particle {
    pub pos: vec2,
    pub vel: vec2,
    pub life: f32 where self >= 0.0,
    pub color: vec4,
}

@copy
struct Varying {
    @builtin(position) clip_pos: vec4,
    @location(0) color: vec4,
}

@gpu(vertex)
fn vert(p: Particle, @builtin(vertex_index) vi: u32) -> Varying {
    let q = vi % 4u32
    let ox = if q == 1u32 || q == 3u32 { 0.2 } else { -0.2 }
    let oy = if q >= 2u32 { 0.2 } else { -0.2 }
    Varying {
        clip_pos: vec4(p.pos + vec2(ox, oy), 0.0, 1.0),
        color: p.color,
    }
}

@gpu(fragment)
fn frag(input: Varying) -> @location(0) vec4 {
    input.color
}

test "shader struct shares exact CPU layout" {
    let p = Particle { pos: vec2(0.0, 0.0), vel: vec2(1.0, 0.0), life: 1.0, color: vec4(0.3, 1.0, 0.6, 1.0) }
    assert p.life == 1.0
}
```

Host effects are forbidden inside `@gpu` functions (`E_GPU_EFFECT` / `E0315` / `E0529`). Open the **@gpu Shader Pipeline** example in the browser playground's **Shaders** tab to inspect live WGSL/MSL/HLSL output and WebGPU/Canvas2D preview.

## Build, measure, and package

```sh
slime new my_game --template game
slime build my_game --target web --release --emit-shaders --out dist_web
slime build my_game --target native --window --release --out dist_native
slime size dist_web/my_game.wasm --ledger
slime package my_game --format app --out dist_pkg       # macOS
slime package my_game --format appdir --out dist_pkg    # Linux
```

Standalone native binaries require no Slime runtime installation on the target machine. Enforce strict size caps with `@!budget(binary_kb <= 512)` or `--budget-bytes`.

## Exercise

Scaffold `my_lib` with `slime new my_lib --template lib`, build it with `slime build my_lib --lib --target web --release --out dist_lib`, and inspect the emitted `.wasm`, `.d.ts`, and `.mjs` files plus `slime size dist_lib/my_lib.wasm --ledger`.
