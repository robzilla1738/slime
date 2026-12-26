// A frame audit reads the same nine populations as the CPU. Keep high
// and low fixed-point units separate so summation order cannot affect drift.
struct Audit {
    high: atomic<i32>,
    low: atomic<i32>,
    invalid: atomic<u32>,
}

@group(0) @binding(0) var<storage, read> records: array<f32>;
@group(0) @binding(1) var<storage, read_write> audit: Audit;
@group(0) @binding(2) var<storage, read_write> values: array<f32>;
@group(0) @binding(3) var<uniform> field: u32;

fn velocity(i: u32) -> vec2f {
    let j = i * 10u;
    let c = records[j];
    let e = records[j+1u];
    let s = records[j+2u];
    let w = records[j+3u];
    let n = records[j+4u];
    let se = records[j+5u];
    let sw = records[j+6u];
    let nw = records[j+7u];
    let ne = records[j+8u];
    let rho = c + e + s + w + n + se + sw + nw + ne;
    let d = se - nw;
    let a = ne - sw;
    return vec2f(e - w + d + a, s - n + d - a) / rho;
}

fn scalar(i: u32) -> f32 {
    if (field == 0u) { return records[i*10u+9u]; }
    if (field == 2u) { return length(velocity(i)) / 0.16; }
    let row = i - i%256u;
    let curl = velocity(row + (i+1u)%256u).y - velocity(row + (i+255u)%256u).y
        - velocity((i+256u)%40960u).x + velocity((i+40704u)%40960u).x;
    return 0.5 + curl * 21.0;
}

@compute @workgroup_size(64)
fn measure(@builtin(global_invocation_id) id: vec3u) {
    var high = 0i;
    var low = 0i;
    var valid = true;
    // Each of 4,096 lanes handles ten sites. A 17-bit fractional limb
    // remains below 2^29 globally once each lane carries its overflow.
    for (var i = id.x; i < 40960u; i += 4096u) {
        for (var j = 0u; j < 9u; j++) {
            let scaled = records[10u*i+j] * 32768.0;
            valid = valid && (scaled >= 0.0 && scaled < 32768.0);
            high += i32(scaled);
            low += i32(fract(scaled) * 131072.0);
        }
        values[i] = scalar(i);
    }
    atomicAdd(&audit.high, high + (low >> 17u));
    atomicAdd(&audit.low, low & 131071i);
    if (!valid) { atomicStore(&audit.invalid, 1u); }
}

@group(0) @binding(0) var<storage, read> samples: array<f32>;
@group(0) @binding(1) var<storage, read> palette: array<u32>;

@vertex
fn triangle(@builtin(vertex_index) index: u32) -> @builtin(position) vec4f {
    let p = vec2f(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4f(2.0*p - 1.0, 0.0, 1.0);
}

// Use the same two-pixels-per-axis interpolation and lookup table as Canvas.
@fragment
fn pigment(@builtin(position) p: vec4f) -> @location(0) vec4f {
    let pixel = vec2u(p.xy);
    let i = pixel.y/2u * 256u + pixel.x/2u;
    let right = i - i%256u + (i+1u)%256u;
    let a = samples[i];
    let b = samples[right];
    let c = samples[(i+256u)%40960u];
    let d = samples[(right+256u)%40960u];
    let top = select(a, (a+b)*0.5, (pixel.x & 1u) != 0u);
    let bottom = select(c, (c+d)*0.5, (pixel.x & 1u) != 0u);
    let value = select(top, (top+bottom)*0.5, (pixel.y & 1u) != 0u);
    return unpack4x8unorm(palette[u32(clamp(value*2048.0, 0.0, 2047.0))]);
}
