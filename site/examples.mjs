export const EXAMPLES = [
  {
    id: "ownership",
    label: "Ownership & E0404",
    entry: "main",
    defaultTab: "output",
    summary: "Law of Exclusivity catches overlapping mutable borrows at compile time.",
    source: `//! Slime enforces the Law of Exclusivity without 'a lifetime annotations.
//! Click "Break E0404" below to see two overlapping mutable borrows rejected live.

@no_alloc
fn swap_values(mut a: i32, mut b: i32) {
    let tmp = a
    a = b
    b = tmp
}

pub fn main() -> i32 {
    let mut left = 19
    let mut right = 42
    swap_values(mut left, mut right)
    left
}

test "swaps distinct mutable locals" {
    let mut a = 1
    let mut b = 9
    swap_values(mut a, mut b)
    assert a == 9 && b == 1
}
`,
    brokenSource: `//! Intentional E0404 demo: passing the same mutable local twice violates exclusivity.
//! Click "Apply Fix" to pass two distinct locals instead.

@no_alloc
fn swap_values(mut a: i32, mut b: i32) {
    let tmp = a
    a = b
    b = tmp
}

pub fn main() -> i32 {
    let mut left = 19
    swap_values(mut left, mut left)
    left
}
`,
  },
  {
    id: "physics",
    label: "SoA Table Physics",
    entry: "simulate_particles",
    defaultTab: "output",
    viz: "particles",
    summary: "Dense SoA table<T> with refinement types and stable retain_mut compaction.",
    source: `//! SoA table<Particle> with refinement bounds and @no_alloc retain_mut compaction.

@copy
pub struct Particle {
    pub pos: vec2,
    pub vel: vec2,
    pub life: f32 where self >= 0.0,
}

@copy
pub struct SimSummary {
    pub alive: u32,
    pub positions: [vec2; 8],
}

@no_alloc
fn step_particles(mut particles: table<Particle>, dt: f32) {
    particles.retain_mut(|mut p| {
        p.vel.y -= 0.45 * dt
        p.pos += p.vel * dt
        if p.life <= dt {
            false
        } else {
            p.life -= dt
            true
        }
    })
}

pub fn simulate_particles() -> SimSummary {
    let mut particles = table.<Particle>.with_capacity(8)
    let _ = particles.try_insert(Particle { pos: vec2(-0.7, -0.2), vel: vec2(0.8, 0.9), life: 1.0 })
    let _ = particles.try_insert(Particle { pos: vec2(-0.4, 0.1), vel: vec2(0.5, 0.6), life: 0.9 })
    let _ = particles.try_insert(Particle { pos: vec2(-0.1, 0.0), vel: vec2(0.2, 0.8), life: 0.1 })
    let _ = particles.try_insert(Particle { pos: vec2(0.1, -0.1), vel: vec2(-0.2, 0.7), life: 0.8 })
    let _ = particles.try_insert(Particle { pos: vec2(0.3, 0.2), vel: vec2(-0.4, 0.5), life: 0.05 })
    let _ = particles.try_insert(Particle { pos: vec2(0.6, -0.3), vel: vec2(-0.6, 1.0), life: 1.2 })

    let dt = 0.08
    for _step in 0i32..6i32 {
        step_particles(mut particles, dt)
    }

    let mut out: [vec2; 8] = [vec2(0.0, 0.0); 8]
    let mut i = 0usize
    for _, p in particles {
        if i < 8usize {
            out[i] = p.pos
            i += 1usize
        }
    }
    SimSummary { alive: particles.len().to_u32(), positions: out }
}

test "dead particles compact out cleanly" {
    let s = simulate_particles()
    assert s.alive == 4u32
}
`,
  },
  {
    id: "synth",
    label: "@no_alloc DSP Synth",
    entry: "render_waveform",
    defaultTab: "output",
    viz: "audio",
    summary: "Real-time @no_alloc PCM waveform synthesis rendered in slime-vm and playable via WebAudio.",
    source: `//! Real-time @no_alloc DSP kernel returning 256 samples directly from slime-vm.
//! Zero heap allocations; click "Play Tone" to hear the exact VM-rendered waveform.

pub const TWO_PI: f32 = 6.2831855

@no_alloc
fn soft_clip(x: f32, drive: f32) -> f32 {
    let d = x * drive
    clamp(d / (1.0 + abs(d)), -1.0, 1.0)
}

@no_alloc
pub fn render_waveform() -> [f32; 256] {
    let mut out: [f32; 256] = [0.0; 256]
    for i in 0i32..256i32 {
        let t = i.to_f32() / 256.0
        let fundamental = sin(t * TWO_PI * 4.0) * 0.72
        let harmonic = sin(t * TWO_PI * 8.0) * 0.24
        let shimmer = sin(t * TWO_PI * 12.0) * 0.12
        out[i.to_usize()] = soft_clip(fundamental + harmonic + shimmer, 1.65)
    }
    out
}

test "waveform stays bounded and non-silent" {
    let w = render_waveform()
    let mut peak = 0.0
    for s in w {
        let a = abs(s)
        assert a <= 1.0
        if a > peak { peak = a }
    }
    assert peak > 0.4
}
`,
  },
  {
    id: "gpu",
    label: "@gpu Shader Pipeline",
    entry: "main",
    defaultTab: "shaders",
    viz: "gpu",
    summary: "Unified CPU + GPU structs validated live by Naga 24.0 into WGSL, MSL, HLSL & SPIR-V.",
    source: `//! Shared CPU + GPU shader compiled live by Naga 24.0 inside slime_wasm.wasm.
//! Unused struct fields (like debug_tag) are reported as pruned SoA vertex columns.

@copy
pub struct Particle {
    pub pos: vec2,
    pub vel: vec2,
    pub life: f32 where self >= 0.0,
    pub color: vec4,
    pub debug_tag: u32,
}

@copy
struct ParticleVarying {
    @builtin(position) clip_pos: vec4,
    @location(0) color: vec4,
    @location(1) uv: vec2,
}

@copy
struct FrameUniform {
    time: f32,
    scale: f32,
}

@gpu(vertex)
fn particle_vert(
    p: Particle,
    @uniform frame: FrameUniform,
    @builtin(vertex_index) vi: u32,
) -> ParticleVarying {
    let q = vi % 4u32
    let ox = if q == 1u32 || q == 3u32 { 1.0 } else { -1.0 }
    let oy = if q >= 2u32 { 1.0 } else { -1.0 }
    let drift = vec2(sin(frame.time + p.pos.y * 3.0) * 0.04, 0.0)
    let center = p.pos + drift + vec2(ox * 0.34, oy) * frame.scale
    ParticleVarying {
        clip_pos: vec4(center, 0.0, 1.0),
        color: vec4(p.color.rgb, clamp(p.color.a * p.life, 0.0, 1.0)),
        uv: vec2(ox, oy),
    }
}

@gpu(fragment)
fn particle_frag(input: ParticleVarying) -> @location(0) vec4 {
    let dist = input.uv.len()
    let glow = clamp(1.0 - dist, 0.0, 1.0)
    vec4(input.color.rgb, input.color.a * glow * glow)
}

pub fn main() -> f32 {
    let p = Particle {
        pos: vec2(0.0, 0.0),
        vel: vec2(1.0, 0.0),
        life: 0.75,
        color: vec4(0.72, 0.95, 0.36, 1.0),
        debug_tag: 0u32,
    }
    p.life
}
`,
  },
  {
    id: "order_policy",
    label: "Order Policy (766 B)",
    entry: "demo_conflict_delta",
    defaultTab: "tests",
    summary: "Real shared business-logic package compiled to a 766 B raw / 459 B gzip WASM library.",
    source: `//! Financial order import policy — compiles with --lib --target web --release
//! to 766 B raw / 459 B gzip WASM (see Byte Ledger & Live Demos tabs).

@copy
pub struct Order {
    pub id: u64,
    pub cents: i64,
}

@copy
pub enum Decision {
    Insert(Order),
    Unchanged,
    RejectNegative,
    ReviewConflict,
}

@copy
pub enum LegacyDecision {
    Insert(Order),
    Replace(Order),
    Unchanged,
    RejectNegative,
}

@no_alloc
pub fn decide(row: Order, existing: Option<Order>) -> Decision {
    if row.cents < 0i64 { return .RejectNegative }
    match existing {
        .None => .Insert(row),
        .Some(old) => if old.cents == row.cents { .Unchanged } else { .ReviewConflict },
    }
}

@no_alloc
fn legacy_delta(row: Order, existing: Option<Order>) -> i64 {
    if row.cents < 0i64 { return 0i64 }
    match existing {
        .None => row.cents,
        .Some(old) => row.cents - old.cents,
    }
}

@no_alloc
fn current_delta(d: Decision) -> i64 {
    match d {
        .Insert(o) => o.cents,
        .Unchanged => 0i64,
        .RejectNegative => 0i64,
        .ReviewConflict => 0i64,
    }
}

@no_alloc
pub fn demo_conflict_delta() -> i64 {
    let old = Some(Order { id: 71u64, cents: 1250i64 })
    let incoming = Order { id: 71u64, cents: 1275i64 }
    let d = decide(incoming, old)
    current_delta(d) - legacy_delta(incoming, old)
}

test "retry with changed cents triggers ReviewConflict" {
    let old = Order { id: 71u64, cents: 1250i64 }
    let incoming = Order { id: 71u64, cents: 1275i64 }
    assert decide(incoming, Some(old)) == .ReviewConflict
}

test "matching retry stays Unchanged" {
    let old = Order { id: 72u64, cents: 900i64 }
    assert decide(old, Some(old)) == .Unchanged
}

test "negative amount is rejected" {
    let bad = Order { id: 73u64, cents: -50i64 }
    assert decide(bad, None) == .RejectNegative
}
`,
  },
  {
    id: "std_tests",
    label: "Stdlib & Unit Tests",
    entry: "main",
    defaultTab: "tests",
    summary: "Virtual filesystem imports embedded std/ modules (use std.math.*) directly in browser.",
    source: `//! Embedded std/ modules (math, color, io, utf8, json, csv, collections, audio, physics2d, ui)
//! live inside slime_wasm.wasm and resolve cleanly with zero network requests.

use std.math.{lerp, clamp01, smoothstep}

@no_alloc
pub fn ease_band(x: f32) -> f32 {
    lerp(10.0, 90.0, smoothstep(0.0, 1.0, clamp01(x)))
}

pub fn main() -> f32 {
    ease_band(0.5)
}

test "smoothstep midpoint maps to exact band center" {
    let mid = ease_band(0.5)
    assert mid > 49.9 && mid < 50.1
}

test "clamps values outside unit range" {
    assert ease_band(-2.0) == 10.0
    assert ease_band(3.0) == 90.0
}
`,
  },
];
