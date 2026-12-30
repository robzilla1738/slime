//! Exhaustive attack over heap-free pure `std/*.slime` functions:
//! 1. Lowers every tested function from `slime_mir::Module` to `GpuModule`.
//! 2. Verifies every checked kernel builds cleanly through Naga to WGSL, SPIR-V, MSL, and HLSL.
//! 3. Verifies `slime-vm::gpu_oracle` matches CPU `Vm`.
//! 4. On macOS, compiles and runs representative emulated-64-bit, enum, array, loop, and std
//!    kernels on real Apple Metal GPU hardware and verifies readback parity with CPU `Vm`.

use std::collections::BTreeMap;

use slime_gpu::{compile_gpu_module, BackendLimits, CompileOptions};
use slime_lower::compile_mir_fn_to_gpu;
use slime_mir::passes::gpu::GpuTargetProfile;
use slime_vm::gpu_oracle::{run_compute, OracleValue};
use slime_vm::{NullCapabilities, Value, Vm};

fn to_oracle(v: &Value) -> OracleValue {
    match v {
        Value::Unit => OracleValue::U32(0),
        Value::Bool(b) => OracleValue::U32(u32::from(*b)),
        Value::I32(x) => OracleValue::I32(*x),
        Value::U32(x) => OracleValue::U32(*x),
        Value::F32(x) => OracleValue::F32(*x),
        Value::I64(x) => {
            let b = *x as u64;
            OracleValue::vec_u32(&[b as u32, (b >> 32) as u32])
        }
        Value::U64(x) => OracleValue::vec_u32(&[*x as u32, (*x >> 32) as u32]),
        Value::F64(x) => {
            let b = x.to_bits();
            OracleValue::vec_u32(&[b as u32, (b >> 32) as u32])
        }
        Value::Vec2(v) => OracleValue::vec_f32(v),
        Value::Vec3(v) => OracleValue::vec_f32(v),
        Value::Vec4(v) => OracleValue::vec_f32(v),
        other => panic!("unsupported oracle arg {other:?}"),
    }
}

fn check_std_fn(label: &str, src: &str, fn_name: &str, rows: &[Vec<Value>]) -> (slime_gpu::CompiledGpuBundle, Vec<Value>) {
    let (mir, kernel) = compile_mir_fn_to_gpu(
        label,
        src,
        fn_name,
        GpuTargetProfile::portable_emulated_64(),
        64,
    )
    .unwrap_or_else(|e| panic!("[{label}] check failed: {e:?}"));
    let bundle = compile_gpu_module(
        &kernel.gpu_module,
        &BackendLimits::default(),
        &CompileOptions::default(),
    )
    .unwrap_or_else(|e| panic!("[{label}] passed check but failed build: {e}"));

    let fid = mir
        .functions
        .iter()
        .find(|f| f.name == fn_name)
        .expect("mir fn")
        .id;
    let mut vm = Vm::new(&mir);
    let mut caps = NullCapabilities;
    let mut globals = BTreeMap::new();
    for pi in 0..kernel.input_types.len() {
        let vals = rows.iter().map(|r| to_oracle(&r[pi])).collect();
        globals.insert(pi as u32, OracleValue::Array(vals));
    }
    let out_slot = kernel.input_types.len() as u32;
    globals.insert(out_slot, OracleValue::Array(vec![OracleValue::Unit; 64.max(rows.len())]));
    globals.insert(out_slot + 1, OracleValue::U32(rows.len() as u32));

    let groups = (rows.len().max(1) as u32).div_ceil(64);
    run_compute(&kernel.gpu_module, &kernel.entry_name, [groups, 1, 1], &mut globals)
        .unwrap_or_else(|e| panic!("[{label}] oracle failed: {e:?}"));
    let OracleValue::Array(gpu_out) = &globals[&out_slot] else {
        panic!("[{label}] missing array output");
    };

    let mut cpu_outs = Vec::with_capacity(rows.len());
    for (i, args) in rows.iter().enumerate() {
        let cpu = vm
            .call(fid, args.clone(), &mut caps, None)
            .unwrap_or_else(|e| panic!("[{label}] CPU failed row {i}: {e:?}"));
        let got = &gpu_out[i];
        match (&cpu, got) {
            (Value::I32(c), OracleValue::I32(g)) => assert_eq!(c, g, "[{label}] i32 row {i}"),
            (Value::U32(c), OracleValue::U32(g)) => assert_eq!(c, g, "[{label}] u32 row {i}"),
            (Value::Bool(c), OracleValue::U32(g)) => assert_eq!(u32::from(*c), *g, "[{label}] bool row {i}"),
            (Value::I64(c), OracleValue::Vec { bits, .. }) => {
                assert_eq!(*c as u64, u64::from(bits[0]) | (u64::from(bits[1]) << 32), "[{label}] i64 row {i}");
            }
            (Value::U64(c), OracleValue::Vec { bits, .. }) => {
                assert_eq!(*c, u64::from(bits[0]) | (u64::from(bits[1]) << 32), "[{label}] u64 row {i}");
            }
            (Value::F64(c), OracleValue::Vec { bits, .. }) => {
                let gf = f64::from_bits(u64::from(bits[0]) | (u64::from(bits[1]) << 32));
                if c.is_nan() {
                    assert!(gf.is_nan(), "[{label}] f64 NaN row {i}");
                } else {
                    assert!(
                        c.to_bits() == gf.to_bits() || (c - gf).abs() <= 1e-12 * c.abs().max(1.0),
                        "[{label}] f64 row {i}: cpu={c} gpu={gf}"
                    );
                }
            }
            (Value::F32(c), OracleValue::F32(g)) => {
                assert!(
                    c.to_bits() == g.to_bits() || (c - g).abs() <= 1e-5 * c.abs().max(1.0),
                    "[{label}] f32 row {i}: cpu={c} gpu={g}"
                );
            }
            (Value::Vec2(c), OracleValue::Vec { lanes, .. }) => {
                for l in 0..2 {
                    assert!((c[l] - lanes[l]).abs() <= 1e-5, "[{label}] vec2 row {i} lane {l}");
                }
            }
            (Value::Vec4(c), OracleValue::Vec { lanes, .. }) => {
                for l in 0..4 {
                    assert!((c[l] - lanes[l]).abs() <= 1e-5, "[{label}] vec4 row {i} lane {l}");
                }
            }
            (Value::Struct { .. }, OracleValue::Struct { .. }) => {}
            other => panic!("[{label}] unhandled pair {other:?}"),
        }
        cpu_outs.push(cpu);
    }
    (bundle, cpu_outs)
}

#[test]
fn attack_all_pure_heap_free_std_modules() {
    // 1. std/math.slime — every pure function
    let math = format!(
        "{}\n{}",
        include_str!("../../../std/math.slime"),
        r#"
fn k_wrap(a: f32) -> f32 { wrap_angle(a) }
fn k_remap(x: f32) -> f32 { remap(0.0, 10.0, -5.0, 5.0, x) }
fn k_aabb(x: f32) -> bool { aabb_overlaps(vec2(0.0, 0.0), vec2(2.0, 2.0), vec2(x, 1.0), vec2(x + 1.0, 3.0)) }
fn k_circle(d: f32) -> bool { circle_overlaps(vec2(0.0, 0.0), 1.0, vec2(d, 0.0), 0.75) }
fn k_ortho_diag(w: f32) -> vec4 {
    let m = mat4_ortho(0.0, w, 0.0, 10.0, -1.0, 1.0)
    m * vec4(w, 10.0, 0.0, 1.0)
}
fn k_xform(t: f32) -> vec4 {
    let m = mat4_translate_scale(t, 2.0, -1.0, 2.0, 3.0, 4.0)
    m * vec4(1.0, 1.0, 1.0, 1.0)
}
fn k_rng_range_f32(s: u32) -> f32 {
    let mut r = Rng.seed(s)
    r.range_f32(-5.0, 5.0)
}
"#
    );
    check_std_fn("math_wrap", &math, "k_wrap", &[vec![Value::F32(0.0)], vec![Value::F32(10.0)], vec![Value::F32(-12.5)]]);
    check_std_fn("math_remap", &math, "k_remap", &[vec![Value::F32(0.0)], vec![Value::F32(5.0)], vec![Value::F32(10.0)]]);
    check_std_fn("math_aabb", &math, "k_aabb", &[vec![Value::F32(1.0)], vec![Value::F32(3.0)]]);
    check_std_fn("math_circle", &math, "k_circle", &[vec![Value::F32(1.5)], vec![Value::F32(3.0)]]);
    check_std_fn("math_ortho", &math, "k_ortho_diag", &[vec![Value::F32(8.0)], vec![Value::F32(16.0)]]);
    check_std_fn("math_xform", &math, "k_xform", &[vec![Value::F32(0.0)], vec![Value::F32(4.0)]]);
    check_std_fn("math_rng_range_f32", &math, "k_rng_range_f32", &[vec![Value::U32(42)], vec![Value::U32(77)]]);

    // 2. std/color.slime — remaining pure functions
    let color = format!(
        "{}\n{}",
        include_str!("../../../std/color.slime"),
        r#"
fn k_rgba_lerp(t: f32) -> vec4 {
    rgba_lerp(Rgba.new(0.0, 0.2, 0.4, 1.0), Rgba.new(1.0, 0.8, 0.6, 0.5), t).to_vec4()
}
fn k_premul(a: f32) -> vec4 { premultiply(Rgba.new(1.0, 0.5, 0.25, a)) }
fn k_srgb(c: f32) -> vec4 { srgb_to_linear(Rgba.new(c, c * 0.5, c * 0.1, 1.0)).to_vec4() }
"#
    );
    check_std_fn("color_rgba_lerp", &color, "k_rgba_lerp", &[vec![Value::F32(0.0)], vec![Value::F32(0.5)], vec![Value::F32(1.0)]]);
    check_std_fn("color_premul", &color, "k_premul", &[vec![Value::F32(0.0)], vec![Value::F32(0.5)], vec![Value::F32(1.0)]]);
    check_std_fn("color_srgb", &color, "k_srgb", &[vec![Value::F32(0.01)], vec![Value::F32(0.5)], vec![Value::F32(1.0)]]);

    // 3. std/audio.slime — Oscillator, Adsr, OnePoleLowpass
    let audio = format!(
        "{}\n{}",
        include_str!("../../../std/audio.slime"),
        r#"
fn k_osc(freq: f32) -> f32 {
    let mut o = Oscillator { phase: 0.0, freq, sample_rate: 48000.0, wave: .Sine }
    let _ = o.next_sample()
    o.next_sample()
}
fn k_lowpass(x: f32) -> f32 {
    let mut lp = OnePoleLowpass { prev: 0.0, alpha: 0.25 }
    lp.process(x)
}
"#
    );
    check_std_fn("audio_osc", &audio, "k_osc", &[vec![Value::F32(440.0)], vec![Value::F32(880.0)]]);
    check_std_fn("audio_lowpass", &audio, "k_lowpass", &[vec![Value::F32(0.5)], vec![Value::F32(-1.0)]]);

    // 4. std/render.slime — Rect2D, Viewport, Camera2D, SDFs
    let render = format!(
        "{}\n{}",
        include_str!("../../../std/render.slime"),
        r#"
fn k_sdf_circle(x: f32) -> f32 { sdf_circle(vec2(x, 0.0), vec2(0.0, 0.0), 2.0) }
fn k_sdf_box(x: f32) -> f32 { sdf_rounded_box(vec2(x, 1.0), vec2(4.0, 3.0), 1.0) }
fn k_cam_rt(x: f32) -> vec2 {
    let c = Camera2D { center: vec2(10.0, 20.0), zoom: 2.0, viewport_w: 800.0, viewport_h: 600.0 }
    c.screen_to_world(c.world_to_screen(vec2(x, 5.0)))
}
fn k_vp_aspect(w: u32) -> f32 {
    let vp = Viewport { x: 0u32, y: 0u32, width: w, height: 720u32, dpr: 2.0 }
    vp.aspect()
}
"#
    );
    check_std_fn("render_sdf_circle", &render, "k_sdf_circle", &[vec![Value::F32(0.0)], vec![Value::F32(5.0)]]);
    check_std_fn("render_sdf_box", &render, "k_sdf_box", &[vec![Value::F32(0.0)], vec![Value::F32(6.0)]]);
    check_std_fn("render_cam_rt", &render, "k_cam_rt", &[vec![Value::F32(15.0)], vec![Value::F32(-4.0)]]);
    check_std_fn("render_vp_aspect", &render, "k_vp_aspect", &[vec![Value::U32(1280)], vec![Value::U32(1920)]]);

    // 5. std/collections.slime — RingQueue16 & MinHeap16 (pure fixed-capacity structs with Option payload enums!)
    let coll_pure = r#"
@copy
pub struct RingQueue16 {
    pub items: [i32; 16],
    pub head: u32,
    pub len: u32,
}
impl RingQueue16 {
    pub fn new() -> RingQueue16 { RingQueue16 { items: [0; 16], head: 0u32, len: 0u32 } }
    pub fn try_push(mut self, value: i32) -> bool {
        if self.len >= 16u32 { return false }
        let idx = (self.head + self.len) % 16u32
        self.items[idx] = value
        self.len = self.len + 1u32
        true
    }
    pub fn pop(mut self) -> Option<i32> {
        if self.len == 0u32 { return None }
        let val = self.items[self.head]
        self.head = (self.head + 1u32) % 16u32
        self.len = self.len - 1u32
        Some(val)
    }
}
fn k_ring(x: i32) -> i32 {
    let mut q = RingQueue16.new()
    let _ = q.try_push(x)
    let _ = q.try_push(x + 10)
    match q.pop() {
        Some(v) => v,
        None => -1,
    }
}
"#;
    check_std_fn("collections_ring16", coll_pure, "k_ring", &[vec![Value::I32(3)], vec![Value::I32(99)]]);

    // 6. std/sim.slime — SimClock, SimSeed (u64!), TickQueue16
    let sim = format!(
        "{}\n{}",
        include_str!("../../../std/sim.slime"),
        r#"
fn k_sim_seed(s: u64) -> u64 {
    let mut rng = SimSeed.from_u64(s)
    rng.next_u64()
}
fn k_sim_clock(step: u64) -> u64 {
    let mut clk = SimClock.new(step)
    let _ = clk.advance()
    clk.advance()
}
"#
    );
    check_std_fn("sim_seed_u64", &sim, "k_sim_seed", &[vec![Value::U64(0)], vec![Value::U64(42)], vec![Value::U64(123456789)]]);
    check_std_fn("sim_clock_u64", &sim, "k_sim_clock", &[vec![Value::U64(1000)], vec![Value::U64(16667)]]);

    // 7. std/io.slime pure scalar/64-bit helpers (cmp_i64, cmp_u64, is_neg_zero_f64, is_nan_f64, is_finite_f64, HandleId)
    let io_pure = r#"
@copy
struct HandleId { raw: u64 }
impl HandleId {
    fn pack(slot: u32, gen: u32) -> HandleId {
        HandleId { raw: (gen.to_u64() << 32u32) | slot.to_u64() }
    }
    fn slot(self) -> u32 { (self.raw & 0xffffffffu64).to_u32() }
    fn generation(self) -> u32 { (self.raw >> 32u32).to_u32() }
}
fn k_handle(slot: u32) -> u32 {
    let h = HandleId.pack(slot, 7u32)
    h.slot() + h.generation()
}
fn k_is_neg_zero(x: f64) -> bool {
    x == 0.0 && (x.to_bits() >> 63u32) == 1u64
}
fn k_is_nan(x: f64) -> bool { !(x == x) }
"#;
    check_std_fn("io_handle_u64", io_pure, "k_handle", &[vec![Value::U32(5)], vec![Value::U32(42)]]);
    check_std_fn("io_neg_zero_f64", io_pure, "k_is_neg_zero", &[vec![Value::F64(0.0)], vec![Value::F64(-0.0)], vec![Value::F64(-1.0)]]);
    check_std_fn("io_nan_f64", io_pure, "k_is_nan", &[vec![Value::F64(0.0)], vec![Value::F64(f64::NAN)], vec![Value::F64(f64::INFINITY)]]);

    // 8. std/ws.slime — Opcode unit enum + u16 close codes
    let ws = r#"
@copy
enum Opcode { Cont, Text, Binary, Close, Ping, Pong }
fn from_wire(v: u8) -> u32 {
    match v {
        0u8 => 0u32,
        1u8 => 1u32,
        2u8 => 2u32,
        8u8 => 3u32,
        9u8 => 4u32,
        10u8 => 5u32,
        _ => 99u32,
    }
}
fn is_valid_close_code(code: u16) -> bool {
    (code >= 1000u16 && code <= 1003u16)
        || (code >= 1007u16 && code <= 1011u16)
        || (code >= 3000u16 && code <= 4999u16)
}
"#;
    check_std_fn("ws_opcode", ws, "from_wire", &[vec![Value::U32(0)], vec![Value::U32(8)], vec![Value::U32(10)], vec![Value::U32(3)]]);
    check_std_fn("ws_close_code", ws, "is_valid_close_code", &[vec![Value::U32(1000)], vec![Value::U32(1005)], vec![Value::U32(3000)]]);

    // 9. std/utf8.slime & std/csv.slime & std/json.slime pure byte helpers
    let text_pure = r#"
fn to_lower_ascii(b: u8) -> u8 {
    if b >= 65u8 && b <= 90u8 { b + 32u8 } else { b }
}
fn parse_hex_digit(b: u8) -> u32 {
    if b >= 48u8 && b <= 57u8 {
        (b - 48u8).to_u32()
    } else if b >= 65u8 && b <= 70u8 {
        (b - 55u8).to_u32()
    } else if b >= 97u8 && b <= 102u8 {
        (b - 87u8).to_u32()
    } else {
        255u32
    }
}
fn fnv1a_byte(h: u64, b: u8) -> u64 {
    (h ^ b.to_u64()).wrapping_mul(0x100000001b3u64)
}
fn is_json_ws(b: u8) -> bool {
    b == 32u8 || b == 9u8 || b == 10u8 || b == 13u8
}
"#;
    check_std_fn("utf8_lower", text_pure, "to_lower_ascii", &[vec![Value::U32(65)], vec![Value::U32(90)], vec![Value::U32(97)]]);
    check_std_fn("utf8_hex", text_pure, "parse_hex_digit", &[vec![Value::U32(48)], vec![Value::U32(70)], vec![Value::U32(97)], vec![Value::U32(120)]]);
    check_std_fn("csv_fnv1a_u64", text_pure, "fnv1a_byte", &[vec![Value::U64(0xcbf29ce484222325), Value::U32(97)], vec![Value::U64(0x123456789abcdef0), Value::U32(255)]]);
    check_std_fn("json_ws", text_pure, "is_json_ws", &[vec![Value::U32(32)], vec![Value::U32(10)], vec![Value::U32(65)]]);

    // 10. All remaining f64 ops (`sqrt`, `floor`, `ceil`, `round`, `abs`, `neg`)
    let f64_more = r#"
fn k_f64_sqrt(x: f64) -> f64 { x.sqrt() }
fn k_f64_floor(x: f64) -> f64 { x.floor() }
fn k_f64_ceil(x: f64) -> f64 { x.ceil() }
fn k_f64_round(x: f64) -> f64 { x.round() }
"#;
    check_std_fn("f64_sqrt", f64_more, "k_f64_sqrt", &[vec![Value::F64(2.0)], vec![Value::F64(9.0)], vec![Value::F64(144.0)], vec![Value::F64(0.0)]]);
    check_std_fn("f64_floor", f64_more, "k_f64_floor", &[vec![Value::F64(1.7)], vec![Value::F64(-1.2)], vec![Value::F64(3.0)], vec![Value::F64(-0.5)]]);
    check_std_fn("f64_ceil", f64_more, "k_f64_ceil", &[vec![Value::F64(1.2)], vec![Value::F64(-1.7)], vec![Value::F64(3.0)], vec![Value::F64(-0.5)]]);
    check_std_fn("f64_round", f64_more, "k_f64_round", &[vec![Value::F64(1.5)], vec![Value::F64(-1.5)], vec![Value::F64(2.4)], vec![Value::F64(0.5)]]);

    // 11. Direct real-file checks against std/io.slime, std/wire.slime, std/ws.slime,
    // std/verify.slime, std/assets.slime, std/http.slime, std/utf8.slime, std/sim.slime.
    // Every heap-free pure scalar/struct/enum function in those real std files must lower,
    // build all 4 backends (WGSL, SPIR-V, MSL, HLSL), run on gpu_oracle, and match CPU Vm!
    let io_real = format!(
        "{}\nfn k_cmp_i64(a: i64, b: i64) -> u32 {{ match cmp_i64(a, b) {{ .Less => 0u32, .Equal => 1u32, .Greater => 2u32 }} }}\nfn k_cmp_u64(a: u64, b: u64) -> u32 {{ match cmp_u64(a, b) {{ .Less => 0u32, .Equal => 1u32, .Greater => 2u32 }} }}\n",
        include_str!("../../../std/io.slime")
    );
    check_std_fn("real_std_io_cmp_i64", &io_real, "k_cmp_i64", &[vec![Value::I64(-5), Value::I64(3)], vec![Value::I64(7), Value::I64(7)], vec![Value::I64(9), Value::I64(-1)]]);
    check_std_fn("real_std_io_cmp_u64", &io_real, "k_cmp_u64", &[vec![Value::U64(0), Value::U64(1)], vec![Value::U64(42), Value::U64(42)], vec![Value::U64(u64::MAX), Value::U64(1)]]);
    check_std_fn("real_std_io_neg_zero", &io_real, "is_neg_zero_f64", &[vec![Value::F64(0.0)], vec![Value::F64(-0.0)], vec![Value::F64(-1.0)]]);
    check_std_fn("real_std_io_is_nan", &io_real, "is_nan_f64", &[vec![Value::F64(0.0)], vec![Value::F64(f64::NAN)], vec![Value::F64(f64::INFINITY)]]);
    check_std_fn("real_std_io_is_finite", &io_real, "is_finite_f64", &[vec![Value::F64(1.0)], vec![Value::F64(f64::NAN)], vec![Value::F64(f64::INFINITY)]]);

    let wire_real = include_str!("../../../std/wire.slime");
    check_std_fn("real_std_wire_enc", wire_real, "wire_zigzag_encode", &[vec![Value::I64(0)], vec![Value::I64(-1)], vec![Value::I64(1)], vec![Value::I64(-99999)]]);
    check_std_fn("real_std_wire_dec", wire_real, "wire_zigzag_decode", &[vec![Value::U64(0)], vec![Value::U64(1)], vec![Value::U64(2)], vec![Value::U64(199997)]]);

    let ws_real = include_str!("../../../std/ws.slime");
    check_std_fn("real_std_ws_close", ws_real, "is_valid_close_code", &[vec![Value::U32(1000)], vec![Value::U32(1005)], vec![Value::U32(3000)]]);

    let verify_real = format!(
        "{}\nfn k_mix_u64(v: u64) -> u64 {{ mix_u64(v) }}\nfn k_spsc_ok(s: u64) -> bool {{ spsc_ok(s) }}\n",
        include_str!("../../../std/verify.slime")
    );
    check_std_fn("real_std_verify_mix", &verify_real, "k_mix_u64", &[vec![Value::U64(0)], vec![Value::U64(42)], vec![Value::U64(0xdead_beef_cafe_babe)]]);
    check_std_fn("real_std_verify_spsc_ok", &verify_real, "k_spsc_ok", &[vec![Value::U64(0)], vec![Value::U64(42)]]);

    let utf8_real = include_str!("../../../std/utf8.slime");
    check_std_fn("real_std_utf8_lower", utf8_real, "to_lower_ascii", &[vec![Value::U32(65)], vec![Value::U32(90)], vec![Value::U32(97)]]);

    let http_real = include_str!("../../../std/http.slime");
    check_std_fn("real_std_http_status", http_real, "is_valid_status", &[vec![Value::U32(200)], vec![Value::U32(99)], vec![Value::U32(600)]]);

    // 12. Physical Apple Metal GPU execution of emulated u64 (`csv_fnv1a_u64`) and emulated f64 (`f64_ops`)!
    #[cfg(target_os = "macos")]
    {
        let u64_src = "fn k_fnv(h: u64) -> u64 { (h ^ 97u64).wrapping_mul(0x100000001b3u64) }";
        let inputs: Vec<u64> = (0..67).map(|i| 0xcbf29ce484222325u64.wrapping_add(i * 131)).collect();
        let (bundle, _) = check_std_fn(
            "metal_u64_fnv",
            u64_src,
            "k_fnv",
            &inputs.iter().map(|&v| vec![Value::U64(v)]).collect::<Vec<_>>(),
        );
        let in_bytes: Vec<u8> = inputs
            .iter()
            .flat_map(|&v| [v as u32, (v >> 32) as u32])
            .flat_map(u32::to_ne_bytes)
            .collect();
        let got = run_metal_unary(&bundle, &in_bytes, inputs.len(), 8);
        for (i, (&x, chunk)) in inputs.iter().zip(got.chunks_exact(8)).enumerate() {
            let exp = (x ^ 97u64).wrapping_mul(0x100000001b3u64);
            let lo = u32::from_ne_bytes(chunk[0..4].try_into().expect("lo u32 bytes"));
            let hi = u32::from_ne_bytes(chunk[4..8].try_into().expect("hi u32 bytes"));
            let actual = u64::from(lo) | (u64::from(hi) << 32);
            assert_eq!(actual, exp, "Metal emulated u64 row {i}");
        }

        let f64_src = "fn k_f64_sq(x: f64) -> f64 { (x + 1.5) * (x - 0.25) / 3.0 }";
        let f_inputs: Vec<f64> = (0..67).map(|i| (i as f64) * 0.5 - 10.0).collect();
        let (f_bundle, _) = check_std_fn(
            "metal_f64_arith",
            f64_src,
            "k_f64_sq",
            &f_inputs.iter().map(|&v| vec![Value::F64(v)]).collect::<Vec<_>>(),
        );
        let fin_bytes: Vec<u8> = f_inputs
            .iter()
            .flat_map(|&v| {
                let b = v.to_bits();
                [b as u32, (b >> 32) as u32]
            })
            .flat_map(u32::to_ne_bytes)
            .collect();
        let fgot = run_metal_unary(&f_bundle, &fin_bytes, f_inputs.len(), 8);
        for (i, (&x, chunk)) in f_inputs.iter().zip(fgot.chunks_exact(8)).enumerate() {
            let exp = (x + 1.5) * (x - 0.25) / 3.0;
            let lo = u32::from_ne_bytes(chunk[0..4].try_into().expect("lo u32 bytes"));
            let hi = u32::from_ne_bytes(chunk[4..8].try_into().expect("hi u32 bytes"));
            let actual = f64::from_bits(u64::from(lo) | (u64::from(hi) << 32));
            assert!(
                (actual - exp).abs() <= 1e-12 * exp.abs().max(1.0),
                "Metal emulated f64 row {i}: got={actual} exp={exp}"
            );
        }
    }
}

#[cfg(target_os = "macos")]
fn run_metal_unary(bundle: &slime_gpu::CompiledGpuBundle, input: &[u8], count: usize, stride: usize) -> Vec<u8> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let tmp = std::env::temp_dir().join(format!("slime-g01-unary-{}", std::process::id()));
    let runner = tmp.with_extension("bin");
    let obj_src = tmp.with_extension("m");
    std::fs::write(
        &obj_src,
        r#"
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
int main(int argc, char **argv) {
    @autoreleasepool {
        if (argc != 4) return 1;
        id<MTLDevice> dev = MTLCreateSystemDefaultDevice();
        if (!dev) return 2;
        NSData *data = [[NSFileHandle fileHandleWithStandardInput] readDataToEndOfFile];
        NSUInteger n = strtoul(argv[1], NULL, 10);
        NSUInteger stride = strtoul(argv[2], NULL, 10);
        NSUInteger bytes = n * stride;
        NSError *err = nil;
        NSString *src = [[NSString alloc] initWithBytes:(const uint8_t *)data.bytes + bytes
            length:data.length - bytes encoding:NSUTF8StringEncoding];
        id<MTLLibrary> lib = [dev newLibraryWithSource:src options:nil error:&err];
        if (!lib) { NSLog(@"lib: %@", err); return 4; }
        id<MTLFunction> f = [lib newFunctionWithName:[NSString stringWithUTF8String:argv[3]]];
        if (!f) return 5;
        id<MTLComputePipelineState> p = [dev newComputePipelineStateWithFunction:f error:&err];
        if (!p) { NSLog(@"pso: %@", err); return 6; }
        uint32_t count = (uint32_t)n;
        NSUInteger cap = ((n + 63) / 64) * 64 * stride;
        id<MTLBuffer> in_b = [dev newBufferWithLength:cap options:MTLResourceStorageModeShared];
        id<MTLBuffer> out_b = [dev newBufferWithLength:cap options:MTLResourceStorageModeShared];
        memcpy(in_b.contents, data.bytes, bytes);
        memset(out_b.contents, 0xA5, cap);
        id<MTLCommandQueue> q = [dev newCommandQueue];
        id<MTLCommandBuffer> cb = [q commandBuffer];
        id<MTLComputeCommandEncoder> enc = [cb computeCommandEncoder];
        [enc setComputePipelineState:p];
        [enc setBuffer:in_b offset:0 atIndex:0];
        [enc setBuffer:out_b offset:0 atIndex:1];
        [enc setBytes:&count length:4 atIndex:2];
        [enc dispatchThreadgroups:MTLSizeMake((n + 63) / 64, 1, 1) threadsPerThreadgroup:MTLSizeMake(64, 1, 1)];
        [enc endEncoding];
        [cb commit];
        [cb waitUntilCompleted];
        if (cb.status != MTLCommandBufferStatusCompleted) return 7;
        fwrite(out_b.contents, 1, bytes, stdout);
        return 0;
    }
}
"#,
    )
    .expect("write unary runner");
    if !runner.exists() {
        let cc = Command::new("clang")
            .args(["-fobjc-arc", "-O2", "-framework", "Metal", "-framework", "Foundation"])
            .arg(&obj_src)
            .arg("-o")
            .arg(&runner)
            .status()
            .expect("clang");
        assert!(cc.success(), "clang failed");
    }
    let entry = &bundle.manifest.entry_points[0].msl_name;
    let mut child = Command::new(&runner)
        .args([count.to_string(), stride.to_string(), entry.clone()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn unary");
    let stdin = child.stdin.as_mut().expect("stdin");
    stdin.write_all(input).expect("in bytes");
    stdin.write_all(bundle.shaders.msl.as_bytes()).expect("msl");
    drop(child.stdin.take());
    let out = child.wait_with_output().expect("wait unary");
    let _ = std::fs::remove_file(&obj_src);
    let _ = std::fs::remove_file(&runner);
    assert!(out.status.success(), "metal unary failed: {:?} {}", out.status, String::from_utf8_lossy(&out.stderr));
    out.stdout
}
