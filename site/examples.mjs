export const EXAMPLES = [
  {
    id: "slimerun_rewind",
    label: "Rewind & Prove (.slimerun)",
    entry: "main",
    defaultTab: "rewind",
    rewindTarget: ".stock",
    summary: "Scrub backward through a crashed checkout trace, inspect last-write provenance, and click Apply 1-Line Fix to watch in-browser slime prove turn FIXED.",
    fixedSource: `//! Slime v0.5.0 Rewind & Prove Challenge — FIXED!
//! Removed the duplicate retry deduction so inventory conservation holds.

@copy
pub struct CheckoutState {
    pub stock: i32,
    pub reserved: i32,
    pub charged_cents: i32,
}

pub fn main() -> i32 {
    let mut state = CheckoutState { stock: 10, reserved: 0, charged_cents: 0 }
    let qty = 4
    state.stock = state.stock - qty
    state.reserved = state.reserved + qty
    state.charged_cents = qty * 1500
    assert state.stock >= 0, "oversold inventory: stock dropped below zero"
    assert state.stock + state.reserved == 10, "inventory conservation broken"
    state.stock
}
`,
    divergedSource: `//! Slime v0.5.0 Rewind & Prove Challenge — DIVERGED!
//! Injecting an unrecorded Clock.delta_secs() capability call breaks deterministic replay.

pub fn main() -> i32 uses { Clock } {
    let _dt = Clock.delta_secs()
    6
}
`,
    source: `//! Slime v0.5.0 Rewind & Prove Challenge.
//! Scrub the .slimerun timeline slider to see state.stock drop from 6 -> -2,
//! then click "Apply 1-Line Fix" to re-run slime prove in the browser!

@copy
pub struct CheckoutState {
    pub stock: i32,
    pub reserved: i32,
    pub charged_cents: i32,
}

pub fn main() -> i32 {
    let mut state = CheckoutState { stock: 10, reserved: 0, charged_cents: 0 }
    let qty = 4
    state.stock = state.stock - qty
    state.reserved = state.reserved + qty
    state.stock = state.stock - (qty * 2)
    state.charged_cents = qty * 1500
    assert state.stock >= 0, "oversold inventory: stock dropped below zero"
    assert state.stock + state.reserved == 10, "inventory conservation broken"
    state.stock
}
`,
  },
  {
    id: "interp_fmt_v05",
    label: "v0.5 Interpolation & fmt_into",
    edition: "0.5",
    entry: "main",
    defaultTab: "output",
    summary: "Edition 0.5 string interpolation ({x:.1}, {mask:x}, {mask:b}), @no_alloc fmt_into into stack bytes, and universal println.",
    source: `//! Slime v0.5 Edition 0.5: single-buffer string interpolation, @no_alloc fmt_into,
//! and universal println(value) for structs, enums, slices, and maps.

@copy
struct Point {
    x: i32,
    y: i32,
}

@no_alloc
fn format_tag(id: i32, temp: f64) -> i32 {
    let mut buf = [0u8; 32]
    match fmt_into(mut buf, "id={id},t={temp:.1}") {
        Ok(out) => out.len().to_i32(),
        Err(FmtError.BufferTooSmall) => -1,
    }
}

pub fn main() -> i32 {
    let score = 42i32
    let pct = 87.64f64
    let mask = 26u32
    let line = "score={score}, pct={pct:.1}, hex={mask:x}, bin={mask:b}"
    println(line)
    let pt = Point { x: 3, y: 7 }
    println(pt)
    let tag_len = format_tag(7, 21.5f64)
    println("fmt_into bytes={tag_len}")
    tag_len
}

test "interpolation and @no_alloc fmt_into agree" {
    let pct = 87.64f64
    assert "pct={pct:.1}" == "pct=87.6"
    assert format_tag(7, 21.5f64) == 11
}
`,
  },
  {
    id: "views_owned_v05",
    label: "v0.5 view Structs & Owned.parse",
    edition: "0.5",
    entry: "main",
    defaultTab: "output",
    summary: "Zero-copy view struct slices, StrSpan offsets, and self-owning Owned.parse(raw, |src| ...) without 'a lifetimes.",
    source: `//! Slime v0.5 zero-copy parsing: \`view struct\` holds borrowed \`str\` slices
//! backed by \`Owned<Pair>\`, validated with zero 'a lifetime annotations.

view struct Pair {
    key: str,
    val: str,
}

fn split_pair(src: str) -> Pair {
    let n = src.len()
    let mut sep = 0usize
    while sep < n {
        if src[sep] == 58u8 {
            return Pair { key: src[0usize..sep], val: src[(sep + 1usize)..n] }
        }
        sep += 1usize
    }
    Pair { key: src, val: "" }
}

fn parse_pair(take raw: String) -> Owned<Pair> {
    Owned.parse(raw, |src| split_pair(src))
}

fn summarize(doc: view Owned<Pair>) -> i32 {
    let v = doc.view()
    let raw = doc.raw_str()
    let sp = raw.span_of(v.key)
    let re = raw.slice(sp)
    println("key={re}, val={v.val}")
    (v.key.len() * 10usize + v.val.len()).to_i32()
}

pub fn main() -> i32 {
    let doc = parse_pair(String.from("host:localhost"))
    summarize(doc)
}

test "Owned.parse preserves zero-copy slices" {
    assert main() == 49
}
`,
  },
  {
    id: "map_views_v05",
    label: "v0.5 Map views & map[k]",
    edition: "0.5",
    entry: "main",
    defaultTab: "output",
    summary: "Borrow non-Copy Map entries directly via Option<view V>, map.entry(k).or_insert_with(...), and map[k].",
    source: `//! Slime v0.5 collections: \`map.get(k)\` returns \`Option<view V>\` with zero clones,
//! \`map.entry(k)\` mutates in place, and \`map[k]\` indexes directly.

struct Item {
    label: String,
    qty: i32,
    price: i32,
}

fn lookup_total(inv: Map<String, Item>, key: str) -> i32 {
    match inv.get(key) {
        Some(item) => item.qty * item.price,
        None => 0,
    }
}

pub fn main() -> i32 {
    let mut inv: Map<String, Item> = Map.new()
    let sword = inv.entry("sword").or_insert_with(|| Item {
        label: String.from("Iron Sword"),
        qty: 2,
        price: 15,
    })
    sword.qty += 1
    let _ = inv.entry("helm").or_insert(Item {
        label: String.from("Helm"),
        qty: 1,
        price: 12,
    })
    let sword_total = lookup_total(inv, "sword")
    let helm_price = inv["helm"].price
    let total = sword_total + helm_price
    println("sword={sword_total}, helm={helm_price}, total={total}")
    total
}

test "map entry and Option<view V> stay zero-copy" {
    assert main() == 57
}
`,
  },
  {
    id: "comptime_codec_v05",
    label: "v0.5 comptime T.fields & [T; N + 1]",
    edition: "0.5",
    entry: "main",
    defaultTab: "output",
    summary: "Compile-time struct reflection with comptime for f in T.fields, rec.(f) access, and const-generic [T; N + 1] arithmetic.",
    source: `//! Slime v0.5 metaprogramming: unroll field-level codecs at compile time using
//! \`comptime for f in T.fields\` and \`rec.(f)\` — plus const-generic \`[T; N + 1]\`.

struct Packet {
    @copy
    id: i32,
    @copy
    seq: i32,
    tag: String,
}

fn append_checksum<const N: usize>(xs: [i32; N]) -> [i32; N + 1] {
    let mut out = [0i32; N + 1]
    let mut sum = 0i32
    let mut i = 0usize
    while i < N {
        out[i] = xs[i]
        sum += xs[i]
        i += 1usize
    }
    out[N] = sum
    out
}

pub fn main() -> i32 {
    let mut pkt = Packet { id: 10, seq: 3, tag: String.from("ok") }
    let mut meta = 0i32
    comptime for f in Packet.fields {
        if f.has_attr("copy") {
            let cur: i32 = pkt.(f)
            pkt.(f) = cur + 1
            meta += 100
        }
        println("field[{f.index}]={f.name}")
    }
    let framed = append_checksum([pkt.id, pkt.seq])
    println("checksum={framed[2usize]}")
    meta + framed[2usize]
}

test "comptime reflection updates @copy fields and computes checksum" {
    assert main() == 215
}
`,
  },
  {
    id: "hello_slime",
    label: "Hello Slime (v0.4)",
    entry: "main",
    defaultTab: "output",
    summary: "First-class println, generic trait method calls, non-Copy Vec<T> place indexing, text-keyed Map<String, i32>, and closure variables.",
    source: `//! Welcome to Slime v0.4 — zero-GC, lifetime-free systems language.
//! Exercises println, generic trait methods, non-Copy Vec<T> place indexing,
//! text-keyed Map<String, i32> with zero-alloc str lookup, and closure vars.

trait Greet {
    fn score(self) -> i32
}

struct Person {
    name: String,
    age: i32,
}

impl Greet for Person {
    fn score(self) -> i32 {
        self.age + self.name.len().to_i32()
    }
}

fn measure<T: Greet>(item: T) -> i32 {
    item.score()
}

pub fn main() -> i32 {
    println("Hello, Slime!")

    let mut people: Vec<Person> = Vec.new()
    people.push(Person { name: String.from("alice"), age: 30 })
    people.push(Person { name: String.from("bob"), age: 25 })
    people[0usize].age = 31
    print("first person: ")
    println(people[0usize].name)
    print("age = ")
    println(people[0usize].age)

    let mut scores: Map<String, i32> = Map.new()
    scores.insert(String.from("alice"), measure(people[0usize]))
    let bonus = 6
    let apply_bonus = |x: i32| x + bonus
    let total = match scores.get("alice") {
        .Some(v) => apply_bonus(v),
        .None => 0,
    }
    print("score with bonus = ")
    println(total)
    total
}

test "hello slime exercises daily-driver features" {
    assert main() == 42
}
`,
  },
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
    source: `//! Embedded std/ modules (math, color, io, utf8, json, csv, collections, audio, physics2d, ui, verify)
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
  {
    id: "columns_v04",
    label: "v0.4 columns<T> & Captures",
    entry: "main",
    defaultTab: "output",
    summary: "Handle-free columns<T>, disjoint project(...) views, and scoped mut local capture in retain_mut.",
    source: `//! v0.4 handle-free columns<T>: zero slot map, zero generation checks.
//! Disjoint column views (pos vs vel) satisfy the Law of Exclusivity statically,
//! and retain_mut borrows outer \`let mut\` counters directly.

@copy
pub struct Particle {
    pub pos: vec2,
    pub vel: vec2,
    pub life: f32 where self >= 0.0,
}

fn integrate(mut pv: columns<Particle, pos>, vv: columns<Particle, vel>, dt: f32) {
    let n = pv.len()
    for i in 0usize..n {
        pv.pos[i] = pv.pos[i] + vv.vel[i] * dt
    }
}

pub fn main() -> i32 {
    let mut cols = columns.<Particle>.with_capacity(4u32)
    cols.push(Particle { pos: vec2(1.0, 2.0), vel: vec2(4.0, 6.0), life: 1.0 })
    cols.push(Particle { pos: vec2(0.0, 0.0), vel: vec2(1.0, 1.0), life: 0.0 })
    cols.push(Particle { pos: vec2(2.0, 1.0), vel: vec2(2.0, 0.0), life: 0.5 })
    integrate(mut cols.project(pos), cols.project(vel), 0.5)

    let mut dropped = 0
    cols.retain_mut(|mut p| {
        if p.life > 0.0 {
            true
        } else {
            dropped += 1
            false
        }
    })
    assert cols.len() == 2usize
    let pv = cols.project(pos)
    (pv.pos[0u32].x.round_i32() * 10) + dropped
}

test "columns project and scoped mut capture" {
    assert main() == 31
}
`,
  },
  {
    id: "linear_v04",
    label: "v0.4 @linear Handles",
    entry: "main",
    defaultTab: "output",
    brokenLabel: "Break E_LINEAR_UNCONSUMED",
    fixLabel: "Apply Fix",
    summary: "Opt-in @linear must-consume types prevent silent transaction leaks across early return or ?.",
    source: `//! v0.4 @linear forces every live handle to be consumed via \`take self\`
//! on every control-flow path. Click "Break E_LINEAR_UNCONSUMED" to drop a Tx early.

@linear
pub struct Tx {
    pub id: i32,
    pub active: bool,
}

impl Tx {
    pub fn begin(id: i32) -> Tx {
        Tx { id, active: true }
    }

    pub fn commit(take self) -> Result<i32, i32> {
        let Tx { id, active } = self
        if active { Ok(id) } else { Err(-1) }
    }

    pub fn rollback(take self) -> i32 {
        let Tx { id, active: _ } = self
        id
    }
}

fn finish_tx(id: i32, ok: bool) -> Result<i32, i32> {
    let tx = Tx.begin(id)
    if ok {
        tx.commit()
    } else {
        let _ = tx.rollback()
        Err(-2)
    }
}

pub fn main() -> i32 {
    match finish_tx(42, true) {
        Ok(v) => v,
        Err(e) => e,
    }
}

test "linear tx consumes on both branches" {
    assert main() == 42
    match finish_tx(9, false) {
        Ok(_) => { assert false },
        Err(code) => { assert code == -2 },
    }
}
`,
    brokenSource: `//! Intentional E_LINEAR_UNCONSUMED demo: returning Err(-2) forgets to consume \`tx\`.
//! Click "Apply Fix" to call \`tx.rollback()\` on the error branch.

@linear
pub struct Tx {
    pub id: i32,
    pub active: bool,
}

impl Tx {
    pub fn begin(id: i32) -> Tx {
        Tx { id, active: true }
    }

    pub fn commit(take self) -> Result<i32, i32> {
        let Tx { id, active } = self
        if active { Ok(id) } else { Err(-1) }
    }

    pub fn rollback(take self) -> i32 {
        let Tx { id, active: _ } = self
        id
    }
}

fn finish_tx(id: i32, ok: bool) -> Result<i32, i32> {
    let tx = Tx.begin(id)
    if !ok {
        return Err(-2)
    }
    tx.commit()
}

pub fn main() -> i32 {
    match finish_tx(42, true) {
        Ok(v) => v,
        Err(e) => e,
    }
}
`,
  },
  {
    id: "gpu_compute_v04",
    label: "v0.4 @workgroup_var Compute",
    entry: "main",
    defaultTab: "shaders",
    summary: "Explicit @workgroup_var shared memory and uniform Gpu.workgroup_barrier() lowered to WGSL, MSL, HLSL & SPIR-V.",
    source: `//! v0.4 explicit compute shader with workgroup shared memory and barrier uniformity.
//! Inspect real Naga output: var<workgroup> / workgroupBarrier() (WGSL),
//! threadgroup (MSL), and groupshared (HLSL).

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

pub fn main() -> f32 {
    21.0 * 2.0
}
`,
  },
  {
    id: "forall_v04",
    label: "v0.4 forall & Const Generics",
    entry: "main",
    defaultTab: "tests",
    summary: "Seeded forall property tests run live in slime-vm alongside const-generic Ring<T, const N: usize>.",
    source: `//! v0.4 seeded forall property tests execute right inside the browser VM
//! alongside const integer generics (\`Ring<T, const N: usize>\`).

@copy
pub struct Ring<T, const N: usize> {
    pub buf: [T; N],
    pub head: usize,
}

pub fn ring_push_i32<const N: usize>(mut r: Ring<i32, N>, val: i32) {
    r.buf[r.head % N] = val
    r.head = r.head.wrapping_add(1usize)
}

pub fn main() -> i32 {
    let mut r = Ring { buf: [0; 4], head: 0usize }
    ring_push_i32(mut r, 10)
    ring_push_i32(mut r, 42)
    r.buf[1usize]
}

test "wrapping add commutes and preserves ring slot" (forall a: i32, b: i32) {
    assert a.wrapping_add(b) == b.wrapping_add(a)
    let mut r = Ring { buf: [0; 4], head: 0usize }
    ring_push_i32(mut r, a)
    assert r.buf[0usize] == a
}

test "u32 xor is self-inverse" (forall x: u32, mask: u32) {
    assert ((x ^ mask) ^ mask) == x
}
`,
  },
];
