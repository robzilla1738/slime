#![allow(clippy::unwrap_used, missing_docs)]

//! Ticket 11: Real 48 kHz polyphonic DSP callback deadline audit & live-edit
//! latency benchmark suite (`p50`/`p95`/`p99`/worst, zero allocations, rollback).

mod support;

// The two FFI boundaries are restricted to this integration-test executable.
#[allow(unsafe_code)]
#[path = "../src/trampoline/allocation_probe.rs"]
mod allocation_probe;
#[allow(unsafe_code)]
#[path = "support/callback_clock.rs"]
mod callback_clock;

use callback_clock::{thread_cpu, Events};

use std::time::{Duration, Instant};

use slime_cranelift::{CraneliftError, HostArg, JitOptions, LiveSession, VerifyMode};
use slime_mir::*;
use slime_vm::{NullCapabilities, Value, Vm};

const SAMPLE_RATE: f32 = 48_000.0;
const VOICES: usize = 4;

fn sp() -> Span {
    Span::new(0, 1, 2)
}

fn percentile(sorted: &[Duration], pct: f64) -> Duration {
    if sorted.is_empty() {
        return Duration::ZERO;
    }
    let idx = ((sorted.len() - 1) as f64 * pct).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// Builds a realistic 48 kHz 4-voice polyphonic synth module:
/// - Phase-accumulating oscillators (sawtooth + triangle blend)
/// - ADSR envelope stage progression
/// - 2-pole cascaded low-pass filter
/// - Cubic soft-clip limiter
///
/// Zero heap/table allocations inside the audio callback (`@no_alloc`).
fn build_polysynth_module(gain_scale: f32) -> (Module, FuncId, FuncId, StructId) {
    let mut m = Module::new("dsp_audit");

    let voice_sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "Voice".into(),
        fields: vec![
            FieldDef { name: "phase".into(), ty: Type::F32, span: sp(), default_value: None },
            FieldDef { name: "inc".into(), ty: Type::F32, span: sp(), default_value: None },
            FieldDef { name: "env".into(), ty: Type::F32, span: sp(), default_value: None },
            FieldDef { name: "stage".into(), ty: Type::U32, span: sp(), default_value: None }, // 0=atk,1=dec,2=sus,3=rel
            FieldDef { name: "lp1".into(), ty: Type::F32, span: sp(), default_value: None },
            FieldDef { name: "lp2".into(), ty: Type::F32, span: sp(), default_value: None },
            FieldDef { name: "amp".into(), ty: Type::F32, span: sp(), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let state_sid = m.add_struct(StructDef {
        id: StructId(1),
        name: "SynthState".into(),
        fields: vec![
            FieldDef {
                name: "voices".into(),
                ty: Type::Array(Box::new(Type::Struct(voice_sid)), VOICES as u32),
                span: sp(),
                default_value: None,
            },
            FieldDef { name: "cutoff".into(), ty: Type::F32, span: sp(), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(),
    });

    // Helper: soft_clip(x: f32) -> f32 = clamp(x, -1, 1) then x - x^3 / 3 scaled by `gain_scale`
    let soft_clip_fn = build_soft_clip_fn(gain_scale);
    let soft_clip_id = m.add_function(soft_clip_fn);

    // Helper: step_voice(v: &mut Voice, cutoff: f32) -> f32 (@no_alloc)
    let mut sv = Function::new("step_voice", Type::F32, sp());
    sv.is_no_alloc = true;
    let pv = sv.add_param(
        "v",
        Type::Ref {
            mutable: true,
            inner: Box::new(Type::Struct(voice_sid)),
        },
        true,
        sp(),
    );
    let cutoff = sv.add_param("cutoff", Type::F32, false, sp());
    let ph = sv.add_local("ph", Type::F32, true, sp());
    let inc = sv.add_local("inc", Type::F32, false, sp());
    let wrap_c = sv.add_local("wc", Type::Bool, false, sp());
    let saw = sv.add_local("saw", Type::F32, false, sp());
    let env = sv.add_local("env", Type::F32, true, sp());
    let stg = sv.add_local("stg", Type::U32, true, sp());
    let is_atk = sv.add_local("ia", Type::Bool, false, sp());
    let is_dec = sv.add_local("id", Type::Bool, false, sp());
    let is_rel = sv.add_local("ir", Type::Bool, false, sp());
    let atk_done = sv.add_local("ad", Type::Bool, false, sp());
    let dec_done = sv.add_local("dd", Type::Bool, false, sp());
    let rel_done = sv.add_local("rd", Type::Bool, false, sp());
    let lp1 = sv.add_local("lp1", Type::F32, false, sp());
    let lp2 = sv.add_local("lp2", Type::F32, false, sp());
    let diff = sv.add_local("diff", Type::F32, false, sp());
    let scaled = sv.add_local("sc", Type::F32, false, sp());
    let amp = sv.add_local("amp", Type::F32, false, sp());
    let raw = sv.add_local("raw", Type::F32, false, sp());
    let out = sv.add_local("out", Type::F32, false, sp());

    let b0 = sv.add_block();
    let b_wrap = sv.add_block();
    let b_env = sv.add_block();
    let b_atk = sv.add_block();
    let b_atk_clamp = sv.add_block();
    let b_not_atk = sv.add_block();
    let b_dec = sv.add_block();
    let b_dec_clamp = sv.add_block();
    let b_not_dec = sv.add_block();
    let b_rel = sv.add_block();
    let b_rel_clamp = sv.add_block();
    let b_flt = sv.add_block();

    sv.block_mut(b0).push(Statement::Assign { place: Place::local(ph), rvalue: Rvalue::Use(Operand::Copy(Place::local(pv).deref().field(0))), span: sp() });
    sv.block_mut(b0).push(Statement::Assign { place: Place::local(inc), rvalue: Rvalue::Use(Operand::Copy(Place::local(pv).deref().field(1))), span: sp() });
    sv.block_mut(b0).push(Statement::Assign { place: Place::local(ph), rvalue: Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(ph), rhs: Operand::copy_local(inc) }, span: sp() });
    sv.block_mut(b0).push(Statement::Assign { place: Place::local(wrap_c), rvalue: Rvalue::BinaryOp { op: BinOp::Ge, lhs: Operand::copy_local(ph), rhs: Operand::Const(ConstValue::F32(1.0)) }, span: sp() });
    sv.block_mut(b0).set_term(Terminator::Branch { cond: Operand::copy_local(wrap_c), then_block: b_wrap, else_block: b_env, span: sp() });

    sv.block_mut(b_wrap).push(Statement::Assign { place: Place::local(ph), rvalue: Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::copy_local(ph), rhs: Operand::Const(ConstValue::F32(1.0)) }, span: sp() });
    sv.block_mut(b_wrap).set_term(Terminator::Goto(b_env));

    sv.block_mut(b_env).push(Statement::Assign { place: Place::local(pv).deref().field(0), rvalue: Rvalue::Use(Operand::copy_local(ph)), span: sp() });
    sv.block_mut(b_env).push(Statement::Assign { place: Place::local(env), rvalue: Rvalue::Use(Operand::Copy(Place::local(pv).deref().field(2))), span: sp() });
    sv.block_mut(b_env).push(Statement::Assign { place: Place::local(stg), rvalue: Rvalue::Use(Operand::Copy(Place::local(pv).deref().field(3))), span: sp() });
    sv.block_mut(b_env).push(Statement::Assign { place: Place::local(is_atk), rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(stg), rhs: Operand::Const(ConstValue::U32(0)) }, span: sp() });
    sv.block_mut(b_env).set_term(Terminator::Branch { cond: Operand::copy_local(is_atk), then_block: b_atk, else_block: b_not_atk, span: sp() });

    sv.block_mut(b_atk).push(Statement::Assign { place: Place::local(env), rvalue: Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(env), rhs: Operand::Const(ConstValue::F32(0.002)) }, span: sp() });
    sv.block_mut(b_atk).push(Statement::Assign { place: Place::local(atk_done), rvalue: Rvalue::BinaryOp { op: BinOp::Ge, lhs: Operand::copy_local(env), rhs: Operand::Const(ConstValue::F32(1.0)) }, span: sp() });
    sv.block_mut(b_atk).set_term(Terminator::Branch { cond: Operand::copy_local(atk_done), then_block: b_atk_clamp, else_block: b_flt, span: sp() });

    sv.block_mut(b_atk_clamp).push(Statement::Assign { place: Place::local(env), rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(1.0))), span: sp() });
    sv.block_mut(b_atk_clamp).push(Statement::Assign { place: Place::local(stg), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(1))), span: sp() });
    sv.block_mut(b_atk_clamp).set_term(Terminator::Goto(b_flt));

    sv.block_mut(b_not_atk).push(Statement::Assign { place: Place::local(is_dec), rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(stg), rhs: Operand::Const(ConstValue::U32(1)) }, span: sp() });
    sv.block_mut(b_not_atk).set_term(Terminator::Branch { cond: Operand::copy_local(is_dec), then_block: b_dec, else_block: b_not_dec, span: sp() });

    sv.block_mut(b_dec).push(Statement::Assign { place: Place::local(env), rvalue: Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::copy_local(env), rhs: Operand::Const(ConstValue::F32(0.0005)) }, span: sp() });
    sv.block_mut(b_dec).push(Statement::Assign { place: Place::local(dec_done), rvalue: Rvalue::BinaryOp { op: BinOp::Le, lhs: Operand::copy_local(env), rhs: Operand::Const(ConstValue::F32(0.65)) }, span: sp() });
    sv.block_mut(b_dec).set_term(Terminator::Branch { cond: Operand::copy_local(dec_done), then_block: b_dec_clamp, else_block: b_flt, span: sp() });

    sv.block_mut(b_dec_clamp).push(Statement::Assign { place: Place::local(env), rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(0.65))), span: sp() });
    sv.block_mut(b_dec_clamp).push(Statement::Assign { place: Place::local(stg), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(2))), span: sp() });
    sv.block_mut(b_dec_clamp).set_term(Terminator::Goto(b_flt));

    sv.block_mut(b_not_dec).push(Statement::Assign { place: Place::local(is_rel), rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(stg), rhs: Operand::Const(ConstValue::U32(3)) }, span: sp() });
    sv.block_mut(b_not_dec).set_term(Terminator::Branch { cond: Operand::copy_local(is_rel), then_block: b_rel, else_block: b_flt, span: sp() });

    sv.block_mut(b_rel).push(Statement::Assign { place: Place::local(env), rvalue: Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::copy_local(env), rhs: Operand::Const(ConstValue::F32(0.001)) }, span: sp() });
    sv.block_mut(b_rel).push(Statement::Assign { place: Place::local(rel_done), rvalue: Rvalue::BinaryOp { op: BinOp::Le, lhs: Operand::copy_local(env), rhs: Operand::Const(ConstValue::F32(0.0)) }, span: sp() });
    sv.block_mut(b_rel).set_term(Terminator::Branch { cond: Operand::copy_local(rel_done), then_block: b_rel_clamp, else_block: b_flt, span: sp() });

    sv.block_mut(b_rel_clamp).push(Statement::Assign { place: Place::local(env), rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(0.0))), span: sp() });
    sv.block_mut(b_rel_clamp).set_term(Terminator::Goto(b_flt));

    // Osc (sawtooth: 2*ph - 1) * env * amp -> 2-pole cascaded LPF
    sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(pv).deref().field(2), rvalue: Rvalue::Use(Operand::copy_local(env)), span: sp() });
    sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(pv).deref().field(3), rvalue: Rvalue::Use(Operand::copy_local(stg)), span: sp() });
    sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(saw), rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(ph), rhs: Operand::Const(ConstValue::F32(2.0)) }, span: sp() });
    sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(saw), rvalue: Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::copy_local(saw), rhs: Operand::Const(ConstValue::F32(1.0)) }, span: sp() });
    sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(amp), rvalue: Rvalue::Use(Operand::Copy(Place::local(pv).deref().field(6))), span: sp() });
    sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(raw), rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(saw), rhs: Operand::copy_local(env) }, span: sp() });
    sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(raw), rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(raw), rhs: Operand::copy_local(amp) }, span: sp() });
    sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(lp1), rvalue: Rvalue::Use(Operand::Copy(Place::local(pv).deref().field(4))), span: sp() });
    sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(lp2), rvalue: Rvalue::Use(Operand::Copy(Place::local(pv).deref().field(5))), span: sp() });
    sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(diff), rvalue: Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::copy_local(raw), rhs: Operand::copy_local(lp1) }, span: sp() });
    sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(scaled), rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(diff), rhs: Operand::copy_local(cutoff) }, span: sp() });
    sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(lp1), rvalue: Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(lp1), rhs: Operand::copy_local(scaled) }, span: sp() });
    sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(diff), rvalue: Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::copy_local(lp1), rhs: Operand::copy_local(lp2) }, span: sp() });
    sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(scaled), rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(diff), rhs: Operand::copy_local(cutoff) }, span: sp() });
    sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(lp2), rvalue: Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(lp2), rhs: Operand::copy_local(scaled) }, span: sp() });
    sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(pv).deref().field(4), rvalue: Rvalue::Use(Operand::copy_local(lp1)), span: sp() });
    sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(pv).deref().field(5), rvalue: Rvalue::Use(Operand::copy_local(lp2)), span: sp() });
    sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(Operand::copy_local(lp2)), span: sp() });
    sv.block_mut(b_flt).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp() });
    let step_voice_id = m.add_function(sv);

    // render_block(state: SynthState, out_buf: &mut [f32]) -> f32 (@no_alloc)
    let mut rb = Function::new("render_block", Type::F32, sp());
    rb.is_pub = true;
    rb.is_no_alloc = true;
    let mut_state = rb.add_param("state", Type::Struct(state_sid), true, sp());
    let out_buf = rb.add_param(
        "out_buf",
        Type::Slice {
            mutable: true,
            elem: Box::new(Type::F32),
        },
        true,
        sp(),
    );
    let frames = rb.add_local("frames", Type::U32, false, sp());
    let i = rb.add_local("i", Type::U32, true, sp());
    let fcond = rb.add_local("fc", Type::Bool, false, sp());
    let vi = rb.add_local("vi", Type::U32, true, sp());
    let vcond = rb.add_local("vc", Type::Bool, false, sp());
    let vref = rb.add_local(
        "vref",
        Type::Ref {
            mutable: true,
            inner: Box::new(Type::Struct(voice_sid)),
        },
        false,
        sp(),
    );
    let cutoff = rb.add_local("cutoff", Type::F32, false, sp());
    let mix = rb.add_local("mix", Type::F32, true, sp());
    let vs = rb.add_local("vs", Type::F32, false, sp());
    let clipped = rb.add_local("clipped", Type::F32, false, sp());
    let peak = rb.add_local("peak", Type::F32, true, sp());
    let abs_s = rb.add_local("abs_s", Type::F32, false, sp());
    let neg_s = rb.add_local("neg_s", Type::F32, false, sp());
    let ni = rb.add_local("ni", Type::U32, false, sp());
    let nvi = rb.add_local("nvi", Type::U32, false, sp());

    let b0 = rb.add_block();
    let bh = rb.add_block();
    let bf = rb.add_block();
    let bvh = rb.add_block();
    let bvb = rb.add_block();
    let bvn = rb.add_block();
    let bclip = rb.add_block();
    let bstore = rb.add_block();
    let be = rb.add_block();

    rb.block_mut(b0).push(Statement::Assign { place: Place::local(frames), rvalue: Rvalue::Len(Place::local(out_buf)), span: sp() });
    rb.block_mut(b0).push(Statement::Assign { place: Place::local(cutoff), rvalue: Rvalue::Use(Operand::Copy(Place::local(mut_state).field(1))), span: sp() });
    rb.block_mut(b0).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))), span: sp() });
    rb.block_mut(b0).push(Statement::Assign { place: Place::local(peak), rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(0.0))), span: sp() });
    rb.block_mut(b0).set_term(Terminator::Goto(bh));

    rb.block_mut(bh).push(Statement::Assign { place: Place::local(fcond), rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::copy_local(frames) }, span: sp() });
    rb.block_mut(bh).set_term(Terminator::Branch { cond: Operand::copy_local(fcond), then_block: bf, else_block: be, span: sp() });

    rb.block_mut(bf).push(Statement::Assign { place: Place::local(mix), rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(0.0))), span: sp() });
    rb.block_mut(bf).push(Statement::Assign { place: Place::local(vi), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))), span: sp() });
    rb.block_mut(bf).set_term(Terminator::Goto(bvh));

    rb.block_mut(bvh).push(Statement::Assign { place: Place::local(vcond), rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(vi), rhs: Operand::Const(ConstValue::U32(VOICES as u32)) }, span: sp() });
    rb.block_mut(bvh).set_term(Terminator::Branch { cond: Operand::copy_local(vcond), then_block: bvb, else_block: bclip, span: sp() });

    rb.block_mut(bvb).push(Statement::Assign {
        place: Place::local(vref),
        rvalue: Rvalue::Borrow {
            mutable: true,
            place: Place::local(mut_state).field(0).index(vi),
        },
        span: sp(),
    });
    rb.block_mut(bvb).set_term(Terminator::Call {
        callee: Operand::FuncRef(step_voice_id),
        args: vec![Operand::move_local(vref), Operand::copy_local(cutoff)],
        dst: Some(Place::local(vs)),
        next: bvn,
        span: sp(),
    });

    rb.block_mut(bvn).push(Statement::Assign { place: Place::local(mix), rvalue: Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(mix), rhs: Operand::copy_local(vs) }, span: sp() });
    rb.block_mut(bvn).push(Statement::Assign { place: Place::local(nvi), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(vi), rhs: Operand::Const(ConstValue::U32(1)) }, span: sp() });
    rb.block_mut(bvn).push(Statement::Assign { place: Place::local(vi), rvalue: Rvalue::Use(Operand::copy_local(nvi)), span: sp() });
    rb.block_mut(bvn).set_term(Terminator::Goto(bvh));

    rb.block_mut(bclip).set_term(Terminator::Call {
        callee: Operand::FuncRef(soft_clip_id),
        args: vec![Operand::copy_local(mix)],
        dst: Some(Place::local(clipped)),
        next: bstore,
        span: sp(),
    });

    rb.block_mut(bstore).push(Statement::Assign { place: Place::local(out_buf).index(i), rvalue: Rvalue::Use(Operand::copy_local(clipped)), span: sp() });
    rb.block_mut(bstore).push(Statement::Assign { place: Place::local(neg_s), rvalue: Rvalue::UnaryOp { op: UnOp::FNeg, operand: Operand::copy_local(clipped) }, span: sp() });
    rb.block_mut(bstore).push(Statement::Assign { place: Place::local(abs_s), rvalue: Rvalue::BinaryOp { op: BinOp::FMax, lhs: Operand::copy_local(clipped), rhs: Operand::copy_local(neg_s) }, span: sp() });
    rb.block_mut(bstore).push(Statement::Assign { place: Place::local(peak), rvalue: Rvalue::BinaryOp { op: BinOp::FMax, lhs: Operand::copy_local(peak), rhs: Operand::copy_local(abs_s) }, span: sp() });
    rb.block_mut(bstore).push(Statement::Assign { place: Place::local(ni), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) }, span: sp() });
    rb.block_mut(bstore).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::copy_local(ni)), span: sp() });
    rb.block_mut(bstore).set_term(Terminator::Goto(bh));

    rb.block_mut(be).set_term(Terminator::Return { value: Operand::copy_local(peak), span: sp() });
    let render_id = m.add_function(rb);

    (m, soft_clip_id, render_id, state_sid)
}

fn build_soft_clip_fn(gain_scale: f32) -> Function {
    let mut f = Function::new("soft_clip", Type::F32, sp());
    f.is_no_alloc = true;
    let x = f.add_param("x", Type::F32, false, sp());
    let s = f.add_local("s", Type::F32, false, sp());
    let c = f.add_local("c", Type::F32, false, sp());
    let x2 = f.add_local("x2", Type::F32, false, sp());
    let x3 = f.add_local("x3", Type::F32, false, sp());
    let third = f.add_local("third", Type::F32, false, sp());
    let out = f.add_local("out", Type::F32, false, sp());
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::Assign { place: Place::local(s), rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(x), rhs: Operand::Const(ConstValue::F32(gain_scale)) }, span: sp() });
    f.block_mut(b0).push(Statement::Assign { place: Place::local(c), rvalue: Rvalue::BinaryOp { op: BinOp::FMax, lhs: Operand::copy_local(s), rhs: Operand::Const(ConstValue::F32(-1.0)) }, span: sp() });
    f.block_mut(b0).push(Statement::Assign { place: Place::local(c), rvalue: Rvalue::BinaryOp { op: BinOp::FMin, lhs: Operand::copy_local(c), rhs: Operand::Const(ConstValue::F32(1.0)) }, span: sp() });
    f.block_mut(b0).push(Statement::Assign { place: Place::local(x2), rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(c), rhs: Operand::copy_local(c) }, span: sp() });
    f.block_mut(b0).push(Statement::Assign { place: Place::local(x3), rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(x2), rhs: Operand::copy_local(c) }, span: sp() });
    f.block_mut(b0).push(Statement::Assign { place: Place::local(third), rvalue: Rvalue::BinaryOp { op: BinOp::FDiv, lhs: Operand::copy_local(x3), rhs: Operand::Const(ConstValue::F32(3.0)) }, span: sp() });
    f.block_mut(b0).push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::copy_local(c), rhs: Operand::copy_local(third) }, span: sp() });
    f.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp() });
    f
}

fn initial_synth_state(state_sid: StructId) -> Value {
    let freqs = [220.0f32, 277.18, 329.63, 440.0];
    let voices = freqs
        .iter()
        .map(|&hz| Value::Struct {
            id: StructId(0),
            fields: vec![
                Value::F32(0.0),
                Value::F32(hz / SAMPLE_RATE),
                Value::F32(0.25),
                Value::U32(0),
                Value::F32(0.0),
                Value::F32(0.0),
                Value::F32(0.25),
            ],
        })
        .collect();
    Value::Struct {
        id: state_sid,
        fields: vec![Value::Array(voices), Value::F32(0.18)],
    }
}

#[test]
fn ticket11_dsp_48khz_deadlines_and_live_edit_latency_audit() {
    let (m, soft_clip_id, render_id, state_sid) = build_polysynth_module(1.0);
    let mut jit = LiveSession::new(
        m.clone(),
        JitOptions {
            verify_mode: VerifyMode::Full,
            ..Default::default()
        },
    )
    .unwrap();
    let mut caps = NullCapabilities;
    let init_state = initial_synth_state(state_sid);

    // 1. Real-time DSP block deadline audit across 64, 128, and 256 frames at 48 kHz.
    let alloc_before = jit.alloc_count();
    // Report all three block sizes and exercise edits even on a noisy host.
    // Every measured miss still fails the audit, regardless of block size.
    let mut probe = support::Probe::new();
    let mut total_underruns = 0;
    let mut host_allocations = 0;
    let trace_events = std::env::var_os("SLIME_SCHED_TRACE").as_deref() == Some("1".as_ref());
    for frames in [64usize, 128, 256] {
        let budget = Duration::from_secs_f64((frames as f64) / (SAMPLE_RATE as f64));
        let mut args = [
            HostArg::Value(init_state.clone()),
            HostArg::Slice {
                elem_ty: Type::F32,
                elems: vec![Value::F32(0.0); frames],
            },
        ];

        // Warm-up passes
        for _ in 0..30 {
            let _ = jit.call_with_host_args(render_id, &mut args, &mut caps).unwrap();
        }

        let mut samples = Vec::with_capacity(300);
        let mut underruns = 0usize;
        let mut last_peak = 0.0f32;
        let mut details = Vec::with_capacity(300);
        let mut cpu_samples = Vec::with_capacity(300);
        for index in 0..300 {
            let start = probe.read();
            let events = trace_events.then(Events::read).flatten();
            let allocations_before = allocation_probe::calls();
            let cpu_start = thread_cpu();
            let t0 = Instant::now();
            let peak_v = jit.call_with_host_args(render_id, &mut args, &mut caps).unwrap();
            let dt = t0.elapsed();
            let cpu = cpu_start.and_then(|before| thread_cpu()?.checked_sub(before));
            let allocations = allocation_probe::calls().wrapping_sub(allocations_before);
            host_allocations += allocations;
            let events = events.and_then(Events::elapsed);
            let scheduling = probe.between(start);
            details.push((index, dt, cpu, scheduling, events, allocations));
            if let Some(value) = cpu {
                cpu_samples.push(value);
            }
            if dt > budget {
                underruns += 1;
            }
            samples.push(dt);
            if let Value::F32(p) = peak_v {
                assert!(p.is_finite() && (0.0..=1.0).contains(&p), "invalid DSP peak {}", p);
                last_peak = p;
            }
        }
        samples.sort();
        let p50 = percentile(&samples, 0.50);
        let p95 = percentile(&samples, 0.95);
        let p99 = percentile(&samples, 0.99);
        let worst = *samples.last().unwrap();
        eprintln!(
            "DSP 48kHz {}f (budget {:.3}ms): p50={:.3}ms p95={:.3}ms p99={:.3}ms worst={:.3}ms underruns={} peak={:.4}",
            frames,
            ms(budget),
            ms(p50),
            ms(p95),
            ms(p99),
            ms(worst),
            underruns,
            last_peak
        );
        // Type 7 interpolation over 300 observations places p99.9 between
        // the last two samples. Preserve the separate maximum and hard gate.
        let position = (samples.len() - 1) * 999;
        let lower = position / 1000;
        let fraction = (position % 1000) as f64 / 1000.0;
        let p999 = samples[lower] + (samples[lower + 1] - samples[lower]).mul_f64(fraction);
        cpu_samples.sort_unstable();
        let cpu_median = (cpu_samples.len() == samples.len()).then(|| percentile(&cpu_samples, 0.5));
        eprintln!(
            "DSP {frames}f p999_ns={} max_ns={} thread_cpu_p50={cpu_median:?}",
            p999.as_nanos(),
            worst.as_nanos()
        );
        // Keep formatting and stderr writes outside the measured series.
        for (index, wall, cpu, scheduling, events, allocations) in details {
            if wall == worst || wall > budget || allocations != 0 {
                eprintln!("DSP {frames}f callback index={index} wall={wall:?} missed={} thread_cpu={cpu:?} scheduler(wait,slices)={scheduling:?} events={events:?} host_allocations={allocations}", wall > budget);
            }
        }
        total_underruns += underruns;
        assert!(last_peak > 0.0, "DSP callback produced silent output");
    }
    eprintln!("DSP 900 callbacks: host_allocations={host_allocations}");
    assert_eq!(jit.alloc_count(), alloc_before, "DSP callbacks must perform zero allocations");

    // 2. Differential check of soft_clip against slime-vm.
    let mut vm = Vm::new(&m);
    for x in [-2.5f32, -0.75, 0.0, 0.5, 1.5] {
        let v = vm.call_by_name("soft_clip", vec![Value::F32(x)]).unwrap();
        let j = jit.call_by_name("soft_clip", vec![Value::F32(x)]).unwrap();
        assert!(v.bit_eq(&j), "soft_clip mismatch at {}: vm={:?}, jit={:?}", x, v, j);
    }

    // 3. Live-edit latency audit: warm body edits (n=25) with stage breakdowns.
    let mut warm_fn = build_soft_clip_fn(0.95);
    warm_fn.id = soft_clip_id;
    let _ = jit.hot_swap_function(warm_fn).unwrap();

    let mut verify_durs = Vec::with_capacity(25);
    let mut compile_durs = Vec::with_capacity(25);
    let mut swap_durs = Vec::with_capacity(25);
    let mut total_durs = Vec::with_capacity(25);
    let mut reports = Vec::with_capacity(25);
    for i in 0..25u32 {
        let gain = 0.5 + (i as f32) * 0.02;
        let mut cand = build_soft_clip_fn(gain);
        cand.id = soft_clip_id;
        let start = probe.read();
        let rep = jit.hot_swap_function(cand).unwrap();
        let scheduling = probe.between(start);
        verify_durs.push(rep.verify_time);
        compile_durs.push(rep.compile_time);
        swap_durs.push(rep.swap_time);
        total_durs.push(rep.total_time);
        reports.push((rep, scheduling));
    }
    for (report, scheduling) in &reports {
        support::report_swap(report, *scheduling);
    }
    verify_durs.sort();
    compile_durs.sort();
    swap_durs.sort();
    total_durs.sort();
    eprintln!(
        "Live body edit (n=25): total p50={:.3}ms p95={:.3}ms | verify p50={:.3}ms | compile p50={:.3}ms | swap p50={:.3}ms",
        ms(percentile(&total_durs, 0.50)),
        ms(percentile(&total_durs, 0.95)),
        ms(percentile(&verify_durs, 0.50)),
        ms(percentile(&compile_durs, 0.50)),
        ms(percentile(&swap_durs, 0.50)),
    );
    let edit_p95 = percentile(&total_durs, 0.95);

    // 4. Failed / incompatible ABI edits (n=10): verify rejection latency + prior working DSP preserved.
    let expected_after_good = jit.call_by_name("soft_clip", vec![Value::F32(0.5)]).unwrap();
    let gen_before_fail = jit.generation();
    let mut fail_durs = Vec::with_capacity(10);
    for _ in 0..10 {
        let mut bad_abi = Function::new("soft_clip", Type::F64, sp());
        bad_abi.id = soft_clip_id;
        bad_abi.add_param("x", Type::F32, false, sp());
        let bb = bad_abi.add_block();
        bad_abi.block_mut(bb).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::F64(0.0)),
            span: sp(),
        });
        let t0 = Instant::now();
        assert!(matches!(
            jit.hot_swap_function(bad_abi),
            Err(CraneliftError::SignatureMismatch { .. })
        ));
        fail_durs.push(t0.elapsed());
    }
    fail_durs.sort();
    eprintln!(
        "Live rejected ABI edit (n=10): p50={:.3}ms p95={:.3}ms",
        ms(percentile(&fail_durs, 0.50)),
        ms(percentile(&fail_durs, 0.95))
    );
    assert_eq!(jit.generation(), gen_before_fail);
    assert_eq!(
        jit.call_by_name("soft_clip", vec![Value::F32(0.5)]).unwrap(),
        expected_after_good
    );

    // Confirm DSP callback still runs cleanly with zero allocations after swaps + failed edits.
    let mut check_args = [
        HostArg::Value(init_state),
        HostArg::Slice {
            elem_ty: Type::F32,
            elems: vec![Value::F32(0.0); 128],
        },
    ];
    let before_call = allocation_probe::calls();
    let heap_before = jit.alloc_count();
    let peak = jit.call_with_host_args(render_id, &mut check_args, &mut caps).unwrap();
    assert_eq!(allocation_probe::calls(), before_call, "first post-edit call allocated");
    assert_eq!(jit.alloc_count(), heap_before, "post-edit callback allocated in Slime");
    assert!(matches!(peak, Value::F32(p) if p.is_finite() && p > 0.0));
    assert_eq!(host_allocations, 0, "host allocations: {host_allocations} (required 0)");
    if std::env::var_os("SLIME_ENFORCE_TIMING").as_deref() != Some("0".as_ref()) {
        assert_eq!(
            total_underruns, 0,
            "DSP underruns: {total_underruns}/900 (required 0)"
        );
        assert!(
            edit_p95 < Duration::from_millis(20),
            "live body edit p95: {edit_p95:?} (required < 20 ms)"
        );
    }
}

#[test]
fn callback_frame_matches_general_marshalling_across_resizes_and_swaps() {
    let (m, clip, render, state_id) = build_polysynth_module(1.0);
    let mut jit = LiveSession::new(m, JitOptions::default()).unwrap();
    let mut caps = NullCapabilities;
    for (turn, frames) in [64, 256, 0, 1, 128, 64].into_iter().enumerate() {
        if turn == 3 {
            let mut replacement = build_soft_clip_fn(0.5);
            replacement.id = clip;
            jit.hot_swap_function(replacement).unwrap();
        }
        let mut state = initial_synth_state(state_id);
        let Value::Struct { fields, .. } = &mut state else { unreachable!() };
        fields[1] = Value::F32(0.1 + turn as f32 * 0.05);
        // HostArg::Struct uses the general recursive marshaller, even when the
        // equivalent Value::Struct can reuse storage for this function.
        let general = HostArg::Struct {
            id: state_id,
            fields: fields.iter().cloned().map(HostArg::Value).collect(),
        };
        let samples = HostArg::Slice {
            elem_ty: Type::F32,
            elems: vec![Value::F32(-0.0); frames],
        };
        let mut actual = [HostArg::Value(state), samples.clone()];
        let mut reference = [general, samples];
        let peak = jit.call_with_host_args(render, &mut actual, &mut caps).unwrap();
        let expected = jit.call_with_host_args(render, &mut reference, &mut caps).unwrap();
        assert!(peak.bit_eq(&expected));
        let HostArg::Slice { elems: got, .. } = &actual[1] else { unreachable!() };
        let HostArg::Slice { elems: want, .. } = &reference[1] else { unreachable!() };
        assert_eq!(got.len(), frames);
        assert_eq!(want.len(), frames);
        for (a, b) in got.iter().zip(want) {
            assert!(a.bit_eq(b), "turn {turn}: {a:?} vs {b:?}");
        }
        if frames > 0 {
            let HostArg::Slice { elems, .. } = &mut actual[1] else { unreachable!() };
            elems[frames - 1] = Value::I32(123);
            assert!(matches!(
                jit.call_with_host_args(render, &mut actual, &mut caps),
                Err(CraneliftError::Trap { code: TrapCode::Panic, .. })
            ));
        }
    }
}
