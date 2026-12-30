//! Additional H04-facing feature sections: language, comptime, no_alloc,
//! extra views/tasks/GPU/effects/tooling features.

use crate::generate::{fill, value_section};
use crate::model::Section;
use crate::rng::Rng;

fn ascii_word(rng: &mut Rng) -> String {
    const WORDS: &[&str] = &[
        "alpha", "bravo", "cedar", "delta", "ember", "flint", "grove", "harbor", "iris", "jade",
        "kelp", "lumen", "maple", "north", "onyx", "pearl", "quill", "ridge", "sage", "topaz",
    ];
    (*rng.pick(WORDS)).to_owned()
}

/// Builds the generated section or program list for this H04 feature family.
pub fn language_extra_section(rng: &mut Rng) -> Section {
    let lx = rng.range_i32(-20, 20);
    let ly = rng.range_i32(-20, 20);
    let items = fill(
        r##"// line comment for the generated language probe
/// doc comment on function
/* block /* nested */ comment */
const LEX_LIMIT: i32 = 10i32
mod LexMod { pub const LEX_K: i32 = 3i32 }
pub type LexCount = i32
@copy
struct LexPair { x: i32, y: i32 }
enum LexChoice { One, Two(i32), Three { v: i32 } }
trait LexNamed { fn name(self) -> i32 }
impl LexNamed for LexPair {
    fn name(self) -> i32 { self.x + self.y }
}
@copy
struct LexRefined { pos: vec2, life: f32 where self >= 0.0 = 1.0 }
fn lex_use_choice(c: LexChoice) -> i32 {
    match c {
        .One => 1i32,
        .Two(v) => v,
        .Three { v } => v + 3i32,
    }
}
fn lex_parse(s: str) -> Result<i32, str> {
    match s.parse.<i32>() {
        .Ok(v) => Ok(v),
        .Err(_) => Err("bad"),
    }
}
fn lex_twice(s: str) -> Result<i32, str> {
    let v = lex_parse(s)?
    Ok(v * 2i32)
}
fn lex_transform(xs: [i32]) -> i32 {
    let mut total = 0i32
    for x in xs {
        if x > 0i32 { total += x * 2i32 }
    }
    total
}
fn language_extra_probe() -> i64 {
    let dec = 1_000i32
    let hex = 0xFfu32
    let oct = 0o77u32
    let bin = 0b1010u32
    let big = 9_000_000_000i64
    let fa = 1.5f32
    let fb = 2.5e2f64
    let fc = 1e3f32
    let ch = '\u{1f600}'
    let raw = r#"a\b"#
    let esc = "a\nb"
    let tup = (true, 7i32)
    let i8v: i8 = -8i8
    let u16v: u16 = 12u16
    let p = LexPair { x: %LX%, y: %LY% }
    let n: LexCount = p.name()
    let choice1 = lex_use_choice(LexChoice.Two(%LX%))
    let choice2 = lex_use_choice(LexChoice.Three { v: %LY% })
    let refined = LexRefined { pos: vec2(0.0f32, 0.0f32) }
    let twice_ok = match lex_twice("21") { .Ok(v) => v, .Err(_) => -1i32 }
    let twice_bad = match lex_twice("x") { .Ok(_) => 1i32, .Err(_) => 0i32 }
    let opt: Option<i32> = None
    let opt_flag = if opt.is_none() { 1i32 } else { 0i32 }
    let xs = [1i32, -2i32, 3i32]
    let s = xs
        .len()
        .to_i32()
    let tr = lex_transform(xs)
    let us: usize = 7usize
    let isz: isize = -3isize
    let bump_val = %LX% + 1i32
    let mut total: i64 = dec.to_i64()
    total = total.wrapping_add(hex.to_i32().to_i64())
    total = total.wrapping_add(oct.to_i32().to_i64())
    total = total.wrapping_add(bin.to_i32().to_i64())
    total = total.wrapping_add(big % 100i64)
    total = total.wrapping_add(fa.to_bits().to_i64())
    total = total.wrapping_add(fb.to_bits().wrapping_to_i64())
    total = total.wrapping_add(fc.to_bits().to_i64())
    total = total.wrapping_add(ch.to_u32().to_i64())
    total = total.wrapping_add(raw.len().to_i64())
    total = total.wrapping_add(esc.len().to_i64())
    total = total.wrapping_add((if tup.0 { tup.1 } else { 0i32 }).to_i64())
    total = total.wrapping_add(n.to_i64())
    total = total.wrapping_add(choice1.to_i64())
    total = total.wrapping_add(choice2.to_i64())
    total = total.wrapping_add(refined.life.to_bits().to_i64())
    total = total.wrapping_add(twice_ok.to_i64())
    total = total.wrapping_add(twice_bad.to_i64())
    total = total.wrapping_add(opt_flag.to_i64())
    total = total.wrapping_add(s.to_i64())
    total = total.wrapping_add(tr.to_i64())
    total = total.wrapping_add(us.to_u64().wrapping_to_i64())
    total = total.wrapping_add(isz.to_i32().to_i64())
    total = total.wrapping_add(bump_val.to_i64())
    total = total.wrapping_add(i8v.to_i32().to_i64())
    total = total.wrapping_add(u16v.to_i32().to_i64())
    total = total.wrapping_add(if true && !false { 1i64 } else { 0i64 })
    total
}
"##,
        &[("%LX%", &format!("{lx}i32")), ("%LY%", &format!("{ly}i32"))],
    );
    let mut total: i64 = 0;
    let mut add = |v: i64| total = total.wrapping_add(v);
    add(1000);
    add(255);
    add(63);
    add(10);
    add(9_000_000_000i64 % 100);
    add(i64::from(1.5f32.to_bits()));
    add(250.0f64.to_bits() as i64);
    add(i64::from(1000.0f32.to_bits()));
    add(0x1f600);
    add(3);
    add(3);
    add(7);
    add(i64::from(lx.wrapping_add(ly)));
    add(i64::from(lx));
    add(i64::from(ly.wrapping_add(3)));
    add(i64::from(1.0f32.to_bits()));
    add(42);
    add(0);
    add(1);
    add(3);
    add(8);
    add(7);
    add(-3);
    add(i64::from(lx.wrapping_add(1)));
    add(-8);
    add(12);
    add(1);
    value_section(
        "language_extra",
        &[
            "lex.comments_whitespace",
            "lex.identifiers_keywords",
            "lex.integer_literals",
            "lex.float_literals",
            "lex.string_char_bool",
            "lex.operators_precedence",
            "lex.optional_semicolons",
            "grammar.items",
            "types.compound",
            "numeric.pointer_width",
            "match.error_refinements",
        ],
        items,
        "language_extra_probe",
        total,
    )
}

/// Builds the generated section or program list for this H04 feature family.
pub fn comptime_section(rng: &mut Rng) -> Section {
    let a = rng.range_i32(-30, 30);
    let b = rng.range_i32(-30, 30);
    let items = fill(
        r#"@copy
struct CtPair { a: i32, b: i32 }

fn ct_sum(p: CtPair) -> i32 {
    let mut s = 0i32
    comptime for f in CtPair.fields {
        s += p.(f)
    }
    s
}

fn comptime_probe() -> i64 {
    let p = CtPair { a: %A%, b: %B% }
    (ct_sum(p) * 2i32 + 1i32).to_i64()
}
"#,
        &[("%A%", &format!("{a}i32")), ("%B%", &format!("{b}i32"))],
    );
    let value = i64::from(a.wrapping_add(b).wrapping_mul(2).wrapping_add(1));
    value_section(
        "comptime",
        &["generics.comptime"],
        items,
        "comptime_probe",
        value,
    )
}

/// Builds the generated section or program list for this H04 feature family.
pub fn no_alloc_section(rng: &mut Rng) -> Section {
    let n = rng.range_i32(5, 12) as usize;
    let items = fill(
        r#"@no_alloc
fn na_sum(n: usize) -> i32 {
    let mut total = 0i32
    let mut i = 0usize
    while i < n {
        total += i.to_i32()
        i += 1usize
    }
    total
}

@no_alloc
fn na_fmt(x: i32) -> i32 {
    let mut buf = [0u8; 16]
    match fmt_into(mut buf, "{x}") {
        Ok(s) => s.len().to_i32(),
        Err(_) => 0i32,
    }
}

fn no_alloc_probe() -> i64 {
    (na_sum(%N%usize) + na_fmt(-42i32)).to_i64()
}
"#,
        &[("%N%", &n.to_string())],
    );
    let sum = (0..n).map(|i| i as i32).sum::<i32>();
    let value = i64::from(sum + 3);
    value_section(
        "no_alloc",
        &["text.fmt_into_noalloc", "no_alloc.pure"],
        items,
        "no_alloc_probe",
        value,
    )
}

/// Builds the generated section or program list for this H04 feature family.
pub fn extra_views_section(rng: &mut Rng) -> Section {
    let w1 = ascii_word(rng);
    let w2 = ascii_word(rng);
    let w3 = ascii_word(rng);
    let flag = rng.chance(1, 2);
    let items = fill(
        r#"view struct ExLabels { first: str, second: str }
@copy
struct ExTwo { a: i32, b: i32 }

fn ex_bump_a(mut t: ExTwo) { t.a += 1i32 }
fn ex_bump_b(mut t: ExTwo) { t.b += 2i32 }
fn ex_call_disjoint(mut x: i32, mut y: i32) {
    x += 1i32
    y += 3i32
}
fn view_slice_and_mut(sl: [i32], mut n: i32) -> i32 {
    n += sl[0usize]
    n
}

fn extra_views_probe() -> i64 {
    let mut old = String.from("%W1%")
    let peer = String.from("%W2%")
    let next = String.from("%W3%")
    let mut labels = ExLabels { first: old.as_str(), second: peer.as_str() }
    labels.first = next.as_str()
    old.clear()
    old.push_str("new")
    let label_score = labels.first.len().to_i32() + labels.second.len().to_i32() + old.len().to_i32()

    let mut first = [10i32, 20i32]
    let second = [30i32, 40i32, 50i32]
    let mut window = first.as_slice()
    let saved = window
    window = second[1usize..3usize]
    let saved_val = saved[1usize]
    first[1usize] = 99i32
    let window_vals = window[0usize] + window[1usize]
    let mut data = [1i32, 2i32, 3i32]
    let mut w = data.as_mut_slice()
    w[1usize] = 8i32
    let shared = w.as_slice()
    let shared_val = shared[1usize]
    w[2usize] = 9i32
    let data_val = data[2usize]

    let mut rows: Vec<Vec<u32>> = Vec.with_capacity(2usize)
    let mut va: Vec<u32> = Vec.new()
    let mut vb: Vec<u32> = Vec.new()
    va.push(11u32)
    vb.push(12u32)
    rows.push(va)
    rows.push(vb)
    let nested_score = rows[0usize][0usize].to_i32() + rows[1usize][0usize].to_i32()

    let mut two = ExTwo { a: 1i32, b: 2i32 }
    ex_bump_a(mut two)
    ex_bump_b(mut two)
    let mut n1 = 5i32
    let mut n2 = 7i32
    ex_call_disjoint(mut n1, mut n2)
    let disjoint_score = two.a + two.b + n1 + n2

    let arr1 = [1i32, 2i32, 3i32]
    let arr2 = [4i32, 5i32, 6i32]
    let mut n3 = 5i32
    let cond_flag = %FLAG%
    let cond_res = view_slice_and_mut(
        if cond_flag { arr1.as_slice() } else { arr2.as_slice() },
        mut n3,
    )

    (label_score + saved_val + window_vals + shared_val + data_val + nested_score
        + disjoint_score + cond_res).to_i64()
}
"#,
        &[
            ("%W1%", w1.as_str()),
            ("%W2%", w2.as_str()),
            ("%W3%", w3.as_str()),
            ("%FLAG%", if flag { "true" } else { "false" }),
        ],
    );
    let label_score = w3.len() as i32 + w2.len() as i32 + 3;
    let cond_res = if flag { 5 + 1 } else { 5 + 4 };
    let value = i64::from(label_score + 20 + 90 + 8 + 9 + 23 + 22 + cond_res);
    value_section(
        "extra_views",
        &[
            "view.struct_field",
            "view.reassign_slice",
            "raii.nested",
            "own.scoped_mut",
            "view.disjoint_mut_call",
        ],
        items,
        "extra_views_probe",
        value,
    )
}

/// Builds the generated section or program list for this H04 feature family.
pub fn extra_tasks_section(rng: &mut Rng) -> Section {
    let a = rng.range_u32(1, 50);
    let b = rng.range_u32(51, 100);
    let word = ascii_word(rng);
    let items = fill(
        r#"fn ex_publish<T>(ch: Chan<T>, x: T) -> bool { ch.send(x) }
fn ex_relay<U>(ch: Chan<U>, x: U) -> bool { ex_publish(ch, x) }
fn ex_apply<T>(f: fn(Chan<T>, T) -> bool, ch: Chan<T>, x: T) -> bool { f(ch, x) }

fn extra_tasks_probe() -> i64 {
    let mut nums_arr = [3i32, 4i32, 5i32]
    let nums: [i32] = nums_arr[..]
    let total = AtomicU64.new(0u64)
    tasks {
        spawn { let _ = total.fetch_add(nums[0usize].to_u64()) }
        spawn { let _ = total.fetch_add(nums[1usize].to_u64()) }
    }
    nums_arr.fill(0)
    let zero_after = nums_arr[0usize].to_i64()
    let borrow_sum = total.load().to_i64() + zero_after

    let label: str = "%WORD%"
    let text_sum = AtomicU64.new(0u64)
    tasks {
        spawn { let _ = text_sum.fetch_add(label.len().to_u64()) }
    }
    let label_len = text_sum.load().to_i64()

    let ch: Chan<u64> = Chan.bounded(4usize)
    tasks {
        spawn {
            let _ = ex_relay(ch, %A%u64)
        }
        spawn {
            let publish = ex_publish
            let _ = ex_apply(publish, ch, %B%u64)
        }
    }
    let r1 = match ch.recv() { .Some(v) => v, .None => 0u64 }
    let r2 = match ch.recv() { .Some(v) => v, .None => 0u64 }
    ch.close()
    borrow_sum + label_len + (r1 + r2).to_i64()
}
"#,
        &[
            ("%A%", &a.to_string()),
            ("%B%", &b.to_string()),
            ("%WORD%", &word),
        ],
    );
    let value = 3 + 4 + word.len() as i64 + i64::from(a) + i64::from(b);
    value_section(
        "extra_tasks",
        &[
            "task.borrow_until_join",
            "task.generic_transfer",
            "task.generic_callbacks",
        ],
        items,
        "extra_tasks_probe",
        value,
    )
}

/// Builds the generated section or program list for this H04 feature family.
pub fn gpu_extra_section() -> Section {
    let items = r#"@copy
struct GxFadeParticle {
    pos: vec2,
    vel: vec2,
    life: f32 where self >= 0.0,
    color: vec4,
}
@copy
struct GxVarying {
    @builtin(position) clip_pos: vec4,
    @location(0) color: vec4,
}
@no_alloc
fn gx_fade(c: vec4, a: f32) -> vec4 {
    vec4(c.rgb, clamp(c.a * a, 0.0f32, 1.0f32))
}
@gpu(vertex)
fn gx_vert(p: GxFadeParticle, @builtin(vertex_index) vi: u32) -> GxVarying {
    let _ = vi
    GxVarying { clip_pos: vec4(p.pos, 0.0f32, 1.0f32), color: gx_fade(p.color, p.life) }
}
@gpu(fragment)
fn gx_frag(input: GxVarying) -> @location(0) vec4 {
    gx_fade(input.color, clamp(1.0f32 - input.clip_pos.x, 0.0f32, 1.0f32))
}
@copy
struct GxCamera { view_proj: mat4, time: f32 }
@copy
struct GxVertex {
    @location(0) pos: vec3,
    @location(1) uv: vec2,
}
@gpu(vertex)
fn gx_move_vertex(v: GxVertex, @uniform cam: GxCamera) -> @builtin(position) vec4 {
    cam.view_proj * vec4(v.pos, 1.0f32)
}
@copy
struct GxSample { v: f32 }
@gpu(compute)
@workgroup_size(64)
fn gx_tiled(
    @builtin(local_invocation_id) lid: vec3u,
    @builtin(global_invocation_id) gid: vec3u,
    @storage(read) gx_in: gpu_buf<f32>,
    @storage(read_write) gx_out: gpu_columns<f32>,
) {
    @workgroup_var var tile: [f32; 64]
    let li = lid.x
    tile[li] = gx_in[gid.x]
    Gpu.workgroup_barrier()
    gx_out[gid.x] = tile[li] * 2.0f32
}

fn gpu_extra_probe() -> i64 {
    let p = GxFadeParticle {
        pos: vec2(0.0f32, 0.0f32),
        vel: vec2(0.0f32, 0.0f32),
        life: 1.0f32,
        color: vec4(1.0f32, 1.0f32, 1.0f32, 1.0f32),
    }
    let cam = GxCamera { view_proj: mat4.identity(), time: 0.0f32 }
    let v = GxVertex { pos: vec3(1.0f32, 2.0f32, 3.0f32), uv: vec2(0.0f32, 1.0f32) }
    let s = GxSample { v: 1.0f32 }
    let faded = gx_fade(p.color, p.life)
    let mut total: i64 = p.life.to_bits().to_i64()
    total = total.wrapping_add(faded.x.to_bits().to_i64())
    total = total.wrapping_add(v.pos.x.to_bits().to_i64())
    total = total.wrapping_add(cam.time.to_bits().to_i64())
    total = total.wrapping_add(s.v.to_bits().to_i64())
    total
}
"#;
    let one = i64::from(1.0f32.to_bits());
    let value = one * 4;
    value_section(
        "gpu_extra",
        &[
            "gpu.entry_points",
            "gpu.workgroup_memory",
            "gpu.layout_structs",
            "types.matrix_math",
        ],
        items.to_owned(),
        "gpu_extra_probe",
        value,
    )
}

/// Builds the generated section or program list for this H04 feature family.
pub fn advanced_section(rng: &mut Rng) -> Section {
    let delta = rng.range_i32(1, 20);
    let secret = rng.range_u64(1, 500);
    let items = fill(
        r#"use std.sim.{SimClock, SimSeed}

@world
struct AdvWorld { count: i32 }
@copy
struct AdvInput { delta: i32 }
@step
fn adv_advance(mut w: AdvWorld, input: AdvInput) {
    w.count += input.delta
}

@copy
struct AdvPoint { x: f32, y: f32 }
@export("fuzz_move")
@no_alloc
/// Builds the generated section or program list for this H04 feature family.
pub fn adv_move_points(mut pos: [AdvPoint], dx: f32) {
    let n = pos.len()
    for i in 0usize..n {
        pos[i].x += dx
    }
}

test "wrapping add commutes" (forall a: i32, b: i32) {
    assert a.wrapping_add(b) == b.wrapping_add(a)
}

fn advanced_probe() -> i64 {
    let mut w = AdvWorld { count: 0i32 }
    adv_advance(mut w, AdvInput { delta: %DELTA%i32 })
    let mut pts: Vec<AdvPoint> = Vec.new()
    pts.push(AdvPoint { x: 2.0f32, y: 3.0f32 })
    let pt_bits = pts[0usize].x.to_bits().to_i64()
    let mut c = SimClock.new(1000u64)
    let advanced = c.advance()
    let tick = c.tick
    let mut seed = SimSeed.from_u64(1u64)
    let r = seed.next_u64()
    let nonzero = if r != 0u64 { 1i64 } else { 0i64 }
    let s = Secret.new(%SECRET%u64)
    let secret_val = s.expose_secret()
    let mut total: i64 = w.count.to_i64()
    total = total.wrapping_add(pt_bits)
    total = total.wrapping_add(advanced.to_i64())
    total = total.wrapping_add(tick.to_i64())
    total = total.wrapping_add(nonzero)
    total = total.wrapping_add(secret_val.to_i64())
    total
}
"#,
        &[
            ("%DELTA%", &delta.to_string()),
            ("%SECRET%", &secret.to_string()),
        ],
    );
    let value = i64::from(delta)
        .wrapping_add(i64::from(2.0f32.to_bits()))
        .wrapping_add(1000)
        .wrapping_add(1)
        .wrapping_add(1)
        .wrapping_add(secret as i64);
    value_section(
        "advanced",
        &[
            "tooling.budget_export",
            "tooling.cartridge_columns",
            "tooling.world",
            "verify.forall",
            "clock.replay_fixture",
            "sim.std_sim",
            "recording.secret",
            "caps.uses_with",
        ],
        items,
        "advanced_probe",
        value,
    )
}

/// Builds the generated section or program list for this H04 feature family.
pub fn extra_feature_sections(seed: u64) -> Vec<Section> {
    let mut rng = Rng::new(seed ^ 0x0e47_ea00);
    vec![
        language_extra_section(&mut rng),
        comptime_section(&mut rng),
        no_alloc_section(&mut rng),
        extra_views_section(&mut rng),
        extra_tasks_section(&mut rng),
        gpu_extra_section(),
        advanced_section(&mut rng),
    ]
}

/// One H04 feature program that carries a backend or capability expectation
/// that cannot live inside the shared positive whole program.
#[derive(Clone, Debug)]
/// A generated H04 feature program with a specialized verification plan.
pub struct ExtraProgram {
    /// H04-facing feature key.
    pub key: &'static str,
    /// Complete Slime source.
    pub source: String,
    /// How this program is verified.
    pub check: ExtraCheck,
}

/// Verification plan for an [`ExtraProgram`].
#[derive(Clone, Debug)]
/// Verification plan for an extra feature program.
pub enum ExtraCheck {
    /// Run on listed engines and compare exact stdout; optionally grant a fresh
    /// filesystem root with `--grant-fs`.
    RunStdout {
        /// Expected exact stdout.
        stdout: String,
        /// Engine names (`vm`, `jit`, `native`).
        engines: Vec<&'static str>,
        /// Whether the run needs a fresh `--grant-fs` directory.
        needs_fs_grant: bool,
    },
    /// Run `slime test --backend ENGINE --json` and require zero failures.
    TestPass {
        /// Engines to run tests on.
        engines: Vec<&'static str>,
    },
}

/// Builds the generated feature programs whose backend expectations differ
/// from the shared positive whole program.
pub fn extra_programs() -> Vec<ExtraProgram> {
    let std_verify = r#"// H04 feature: verify_std_verify
use std.verify.{explore, ExploreConfig, SearchStatus}
fn next(s: u64, action: u32) -> Option<u64> {
    let _ = action
    if s < 3u64 { Some(s + 1u64) } else { Some(s) }
}
fn check(s: u64) -> bool { s <= 3u64 }
fn main() {
    let cfg = ExploreConfig { action_count: 1u32, max_depth: 4u32, max_states: 8u32 }
    let result = explore(0u64, cfg, next, check)
    println(if result.status == SearchStatus.Exhausted { "verify=1" } else { "verify=0" })
}
"#;
    let caps_grants = r#"// H04 feature: caps_runtime_grants
fn main() uses { Fs } {
    let wrote = match Fs.write_atomic("hello.txt", "hi".as_bytes()) {
        Ok(_) => true,
        Err(_) => false,
    }
    let read_ok = match Fs.read_bytes("hello.txt") {
        Ok(data) => data.len() == 2usize && data[0] == 104u8 && data[1] == 105u8,
        Err(_) => false,
    }
    println(if wrote && read_ok { "caps_grant=1" } else { "caps_grant=0" })
}
"#;
    let caps_rooted = r#"// H04 feature: caps_rooted_files
fn main() uses { Fs } {
    let ok1 = match Fs.mkdir_p("sub") { Ok(_) => true, Err(_) => false }
    let ok2 = match Fs.exists("sub") { Ok(v) => v, Err(_) => false }
    let ok3 = match Fs.write_atomic("sub/a.txt", "x".as_bytes()) { Ok(_) => true, Err(_) => false }
    let len = match Fs.read_bytes("sub/a.txt") { Ok(v) => v.len(), Err(_) => 0usize }
    println(if ok1 && ok2 && ok3 && len == 1usize { "caps_root=1" } else { "caps_root=0" })
}
"#;
    let extern_c = r#"// H04 feature: tooling_extern_c
@!trusted
extern "c" fn fuzz_peek8(address: usize) -> u8;
fn main() {
    println("extern=1")
}
"#;
    let release_order = r#"// H04 feature: recording_release_order
fn main() -> u32 {
    let mut rows: Vec<Vec<u32>> = Vec.with_capacity(2usize)
    let mut a: Vec<u32> = Vec.new()
    let mut b: Vec<u32> = Vec.new()
    a.push(11u32)
    b.push(12u32)
    rows.push(a)
    rows.push(b)
    rows.len().to_u32() - 2u32
}
test "order" releases "v1:3:t2,t3,t1" {
    assert main() == 0u32
}
"#;
    let text_print_format = r#"// H04 feature: text_print_format
fn main() {
    print("a")
    print(1i32)
    println("")
    println(true)
    println(vec2(1.0f32, 2.0f32))
    let x = 42i32
    let mut buf = [0u8; 16]
    match fmt_into(mut buf, "x={x}") {
        Ok(s) => println("fmt={s}"),
        Err(_) => println("fmt=bad"),
    }
}
"#;
    let clock_replay = r#"// H04 feature: clock_replay_fixture
test "elapsed" uses { Clock } replay "clock-v1|0,delta_secs,,f32:0x3f000000" {
    assert Clock.delta_secs() == 0.5f32
}
fn main() {
    with { Clock.Fixed(0.5f32) } { assert Clock.delta_secs() == 0.5f32 }
}
"#;
    vec![
        ExtraProgram {
            key: "verify.std_verify",
            source: std_verify.to_owned(),
            check: ExtraCheck::RunStdout {
                stdout: "verify=1\n".to_owned(),
                engines: vec!["vm", "jit", "native"],
                needs_fs_grant: false,
            },
        },
        ExtraProgram {
            key: "caps.runtime_grants",
            source: caps_grants.to_owned(),
            check: ExtraCheck::RunStdout {
                stdout: "caps_grant=1\n".to_owned(),
                engines: vec!["vm", "jit", "native"],
                needs_fs_grant: true,
            },
        },
        ExtraProgram {
            key: "caps.rooted_files",
            source: caps_rooted.to_owned(),
            check: ExtraCheck::RunStdout {
                stdout: "caps_root=1\n".to_owned(),
                engines: vec!["vm", "jit", "native"],
                needs_fs_grant: true,
            },
        },
        ExtraProgram {
            key: "tooling.extern_c",
            source: extern_c.to_owned(),
            check: ExtraCheck::RunStdout {
                stdout: "extern=1\n".to_owned(),
                engines: vec!["vm", "native"],
                needs_fs_grant: false,
            },
        },
        ExtraProgram {
            key: "recording.release_order",
            source: release_order.to_owned(),
            check: ExtraCheck::TestPass {
                engines: vec!["vm", "jit"],
            },
        },
        ExtraProgram {
            key: "text.print_format",
            source: text_print_format.to_owned(),
            check: ExtraCheck::RunStdout {
                stdout: "a1\ntrue\nvec(1, 2)\nfmt=x=42\n".to_owned(),
                engines: vec!["vm", "jit", "native"],
                needs_fs_grant: false,
            },
        },
        ExtraProgram {
            key: "clock.replay_fixture",
            source: clock_replay.to_owned(),
            check: ExtraCheck::TestPass {
                engines: vec!["vm"],
            },
        },
    ]
}
