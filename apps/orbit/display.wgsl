// Each star is one instance. Quad expansion keeps the same soft radial
// falloff as the WebGL point renderer at any pixel density.
struct Varyings {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
    @location(1) color: vec3f,
}
@group(0) @binding(0) var<uniform> viewport: vec4f;
@vertex
fn star(@location(0) state: vec4f, @builtin(instance_index) i: u32,
        @builtin(vertex_index) corner: u32) -> Varyings {
    let uv = vec2f(f32(corner & 1u), f32(corner >> 1u)) * 2.0 - 1.0;
    let z = sin(f32(i) * 91.137);
    let bright = step(0.994, z);
    let size = max(1.5, (2.1 + 2.5 * bright) * viewport.w);
    let tilt = mat2x2f(vec2f(cos(-0.37), sin(-0.37)), vec2f(-sin(-0.37), cos(-0.37)) * 0.74);
    let projected = tilt * state.xy + vec2f(0.0, z * 0.027 * cos(f32(i) * 0.023));
    let pos = (projected * viewport.z * 2.0 + uv * size) / viewport.xy;
    let r = length(state.xy);
    let cold = mix(vec3f(0.18,0.44,1.0), vec3f(0.26,0.96,0.86), smoothstep(0.42,0.95,r));
    let rgb = mix(vec3f(1.0,0.49,0.19),cold,smoothstep(0.12,0.38,r)) * (0.36 + 0.2*z + 0.44*bright);
    return Varyings(vec4f(pos.x,-pos.y,0.0,1.0), uv, rgb);
}
@fragment
fn pixel(in: Varyings) -> @location(0) vec4f {
    let falloff = max(0.0, 1.0 - dot(in.uv, in.uv));
    return vec4f(in.color * falloff * falloff, 1.0);
}
