//! Independent blind adversarial test suite for helium2-wave2b-llvm (rev-alpha).
//! Written strictly against base APIs (0b3658dd) and deliverable contracts before
//! inspecting the diff or author tests.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use slime_diagnostics::SourceMap;
use slime_llvm::emit::profile::pgo::{merge_profiles, validate_profile_for_target};
use slime_llvm::emit::profile::recording::parse_profile_or_recording;
use slime_llvm::emit::host_triple;
use slime_llvm::{
    compile_native, emit_module, emit_module_with_sources, CodegenOptions, OptLevel, Target,
    TrapMode,
};
use slime_mir::opt::profile::ProfileData;
use slime_mir::simd::LanesMetadata;
use slime_mir::{
    AggregateKind, BinOp, BufferLayout, CastKind, ConstValue, ExternFnDef, FieldDef,
    ForkGpuKernel, FuncSig, Function, Module, Operand, Place, Rvalue, Span, Statement, StructDef,
    TableTypeDef, Terminator, TrapCode, Type, UnOp,
};

static TMP_SEQ: AtomicUsize = AtomicUsize::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "slime_rev_alpha_wave2b_{tag}_{}_{}",
            std::process::id(),
            id
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn sp() -> Span {
    Span::synthetic()
}

fn ret_term(val: Operand) -> Terminator {
    Terminator::Return {
        value: val,
        span: sp(),
    }
}

fn assign(f: &mut Function, bb: slime_mir::BlockId, dst: Place, rv: Rvalue) {
    f.block_mut(bb).push(Statement::Assign {
        place: dst,
        rvalue: rv,
        span: sp(),
    });
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn build_slmrun02(hdr_json: &str) -> Vec<u8> {
    let hdr = hdr_json.as_bytes();
    let mut out = Vec::new();
    out.extend_from_slice(b"SLMRUN02");
    out.extend_from_slice(&(hdr.len() as u32).to_le_bytes());
    out.extend_from_slice(&fnv1a64(hdr).to_le_bytes());
    out.extend_from_slice(hdr);
    out
}

fn build_slmrun01(triple: &str) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&1u16.to_le_bytes()); // version
    body.extend_from_slice(&[0u8; 64]); // build_sha256 + iface_sha256
    body.extend_from_slice(&(triple.len() as u32).to_le_bytes());
    body.extend_from_slice(triple.as_bytes());
    body.extend_from_slice(&0u64.to_le_bytes()); // seed
    body.push(0); // fidelity
    body.push(0); // portable
    body.extend_from_slice(&1u32.to_le_bytes()); // ring_tasks
    body.extend_from_slice(&64u32.to_le_bytes()); // ring_bytes_per_task
    body.extend_from_slice(&0u32.to_le_bytes()); // events_len
    let csum = fnv1a64(&body);
    let mut out = Vec::new();
    out.extend_from_slice(b"SLMRUN01");
    out.extend_from_slice(&body);
    out.extend_from_slice(&csum.to_le_bytes());
    out
}

#[test]
fn blind_v04_wildcard_triples_rejected_everywhere() {
    let wildcards = ["", " ", "   ", "\t", "local", " local ", "\tlocal\n"];
    let arm = "arm64-apple-darwin";
    let linux = "x86_64-pc-linux-gnu";

    // Positive control.
    let mut ok_p = ProfileData::new(arm, "0.1.0");
    ok_p.record_func("main", 10);
    validate_profile_for_target(&ok_p, arm).expect("matching concrete triple must pass");

    let mut ok_p2 = ProfileData::new(arm, "0.1.0");
    ok_p2.record_func("helper", 5);
    let merged = merge_profiles(&[ok_p.clone(), ok_p2]).expect("matching concrete merge must pass");
    assert_eq!(merged.func_hits.get("main").copied(), Some(10));
    assert_eq!(merged.func_hits.get("helper").copied(), Some(5));

    // validate_profile_for_target must reject wildcards on BOTH sides.
    for w in wildcards {
        let mut pw = ProfileData::new(w, "0.1.0");
        pw.record_func("main", 1);
        assert!(
            validate_profile_for_target(&pw, arm).is_err(),
            "profile wildcard `{w:?}` must be rejected against `{arm}`"
        );
        assert!(
            validate_profile_for_target(&ok_p, w).is_err(),
            "target wildcard `{w:?}` must be rejected against `{arm}`"
        );
        assert!(
            validate_profile_for_target(&pw, w).is_err(),
            "double wildcard `{w:?}` must be rejected"
        );
    }

    // merge_profiles must reject wildcards (alone, mixed, or bridging incompatible targets).
    let mut lin_p = ProfileData::new(linux, "0.1.0");
    lin_p.record_func("main", 1);
    assert!(
        merge_profiles(&[ok_p.clone(), lin_p.clone()]).is_err(),
        "incompatible concrete triples must fail merge"
    );
    for w in wildcards {
        let mut pw = ProfileData::new(w, "0.1.0");
        pw.record_func("main", 1);
        assert!(
            merge_profiles(&[pw.clone()]).is_err(),
            "singleton wildcard merge `{w:?}` must fail"
        );
        assert!(
            merge_profiles(&[pw.clone(), pw.clone()]).is_err(),
            "double wildcard merge `{w:?}` must fail"
        );
        assert!(
            merge_profiles(&[pw.clone(), ok_p.clone()]).is_err(),
            "mixed wildcard+concrete merge `{w:?}` + `{arm}` must fail"
        );
        assert!(
            merge_profiles(&[ok_p.clone(), pw.clone()]).is_err(),
            "mixed concrete+wildcard merge `{arm}` + `{w:?}` must fail"
        );
        assert!(
            merge_profiles(&[ok_p.clone(), pw, lin_p.clone()]).is_err(),
            "bridging wildcard merge `{arm}` + `{w:?}` + `{linux}` must fail"
        );
    }

    // parse_profile_or_recording: SLMRUN02, SLMRUN01, SLMRNG01, text profile.
    assert!(
        parse_profile_or_recording(b"SLMRNG01\x00\x00\x00\x00\x00\x00\x00\x00", arm, "0.1.0")
            .is_err(),
        "raw SLMRNG01 must be rejected"
    );

    let ok_r2 = build_slmrun02(
        r#"{"format_version":2,"complete":true,"dropped_events":0,"target_triple":"arm64-apple-darwin"}"#,
    );
    assert!(parse_profile_or_recording(&ok_r2, arm, "0.1.0").is_ok());

    let ok_r1 = build_slmrun01(arm);
    assert!(parse_profile_or_recording(&ok_r1, arm, "0.1.0").is_ok());

    for w in wildcards {
        let escaped = w.replace('\t', "\\t").replace('\n', "\\n");
        let r2 = build_slmrun02(&format!(
            r#"{{"format_version":2,"complete":true,"dropped_events":0,"target_triple":"{escaped}"}}"#
        ));
        assert!(
            parse_profile_or_recording(&r2, arm, "0.1.0").is_err(),
            "SLMRUN02 with wildcard target_triple `{w:?}` must be rejected"
        );
        let r1 = build_slmrun01(w);
        assert!(
            parse_profile_or_recording(&r1, arm, "0.1.0").is_err(),
            "SLMRUN01 with wildcard target_triple `{w:?}` must be rejected"
        );
        let r2_default = build_slmrun02(r#"{"format_version":2,"complete":true,"dropped_events":0}"#);
        assert!(
            parse_profile_or_recording(&r2_default, w, "0.1.0").is_err(),
            "SLMRUN02 omitting target_triple with wildcard default `{w:?}` must be rejected"
        );
        let mut text_p = ProfileData::new(w, "0.1.0");
        text_p.record_func("main", 1);
        let text = text_p.encode_text();
        let parsed_text = parse_profile_or_recording(text.as_bytes(), arm, "0.1.0");
        if let Ok(p) = parsed_text {
            assert!(
                validate_profile_for_target(&p, arm).is_err(),
                "text profile wildcard `{w:?}` slipped past both parse and validate"
            );
        }
    }
}

fn build_nan_test_module() -> Module {
    let mut m = Module::new("blind_v02_nan");
    let ext_f32 = m.add_extern_fn(ExternFnDef {
        id: slime_mir::ExternFnId(0),
        symbol: "c_raw_nan_f32".to_owned(),
        library: None,
        params: vec![Type::U32],
        param_is_mut_ptr: vec![false],
        ret: Type::F32,
    });
    let s_box = m.add_struct(StructDef {
        id: slime_mir::StructId(0),
        name: "FBox".to_owned(),
        fields: vec![FieldDef {
            name: "v".to_owned(),
            ty: Type::F32,
            span: sp(),
            default_value: None,
        }],
        is_copy: true,
        is_world: false,
        span: sp(),
    });

    // Helper fn: write raw f32 via &mut ref.
    let mut f_mut = Function::new("poison_ref_f32", Type::Unit, sp());
    let p_ref = f_mut.add_param(
        "r",
        Type::Ref {
            mutable: true,
            inner: Box::new(Type::F32),
        },
        false,
        sp(),
    );
    let p_bits = f_mut.add_param("bits", Type::U32, false, sp());
    let l_val = f_mut.add_local("v", Type::F32, false, sp());
    let bb = f_mut.add_block();
    assign(
        &mut f_mut,
        bb,
        Place::local(l_val),
        Rvalue::Cast {
            kind: CastKind::BitsToF32,
            operand: Operand::copy_local(p_bits),
        },
    );
    assign(
        &mut f_mut,
        bb,
        Place::local(p_ref).deref(),
        Rvalue::Use(Operand::copy_local(l_val)),
    );
    f_mut.block_mut(bb).set_term(ret_term(Operand::Const(ConstValue::Unit)));
    let id_mut_f32 = m.add_function(f_mut);

    let mut f_mut64 = Function::new("poison_ref_f64", Type::Unit, sp());
    let p_ref = f_mut64.add_param(
        "r",
        Type::Ref {
            mutable: true,
            inner: Box::new(Type::F64),
        },
        false,
        sp(),
    );
    let p_bits = f_mut64.add_param("bits", Type::U64, false, sp());
    let l_val = f_mut64.add_local("v", Type::F64, false, sp());
    let bb = f_mut64.add_block();
    assign(
        &mut f_mut64,
        bb,
        Place::local(l_val),
        Rvalue::Cast {
            kind: CastKind::BitsToF64,
            operand: Operand::copy_local(p_bits),
        },
    );
    assign(
        &mut f_mut64,
        bb,
        Place::local(p_ref).deref(),
        Rvalue::Use(Operand::copy_local(l_val)),
    );
    f_mut64.block_mut(bb).set_term(ret_term(Operand::Const(ConstValue::Unit)));
    let id_mut_f64 = m.add_function(f_mut64);

    // 1. f32_add_raw(raw: u32) -> u32
    {
        let mut f = Function::new("f32_add_raw", Type::U32, sp());
        f.is_pub = true;
        let raw = f.add_param("raw", Type::U32, false, sp());
        let x = f.add_local("x", Type::F32, false, sp());
        let y = f.add_local("y", Type::F32, false, sp());
        let out = f.add_local("out", Type::U32, false, sp());
        let bb = f.add_block();
        assign(&mut f, bb, Place::local(x), Rvalue::Cast { kind: CastKind::BitsToF32, operand: Operand::copy_local(raw) });
        assign(&mut f, bb, Place::local(y), Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(x), rhs: Operand::Const(ConstValue::F32(0.0)) });
        assign(&mut f, bb, Place::local(out), Rvalue::Cast { kind: CastKind::F32ToBits, operand: Operand::copy_local(y) });
        f.block_mut(bb).set_term(ret_term(Operand::copy_local(out)));
        m.add_function(f);
    }

    // 2. f32_add_two_raw(a: u32, b: u32) -> u32
    {
        let mut f = Function::new("f32_add_two_raw", Type::U32, sp());
        f.is_pub = true;
        let a = f.add_param("a", Type::U32, false, sp());
        let b = f.add_param("b", Type::U32, false, sp());
        let fa = f.add_local("fa", Type::F32, false, sp());
        let fb = f.add_local("fb", Type::F32, false, sp());
        let y = f.add_local("y", Type::F32, false, sp());
        let out = f.add_local("out", Type::U32, false, sp());
        let bb = f.add_block();
        assign(&mut f, bb, Place::local(fa), Rvalue::Cast { kind: CastKind::BitsToF32, operand: Operand::copy_local(a) });
        assign(&mut f, bb, Place::local(fb), Rvalue::Cast { kind: CastKind::BitsToF32, operand: Operand::copy_local(b) });
        assign(&mut f, bb, Place::local(y), Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(fa), rhs: Operand::copy_local(fb) });
        assign(&mut f, bb, Place::local(out), Rvalue::Cast { kind: CastKind::F32ToBits, operand: Operand::copy_local(y) });
        f.block_mut(bb).set_term(ret_term(Operand::copy_local(out)));
        m.add_function(f);
    }

    // 3. f32_same_block_overwrite(raw: u32) -> u32
    {
        let mut f = Function::new("f32_same_block_overwrite", Type::U32, sp());
        f.is_pub = true;
        let raw = f.add_param("raw", Type::U32, false, sp());
        let x = f.add_local("x", Type::F32, true, sp());
        let y = f.add_local("y", Type::F32, false, sp());
        let out = f.add_local("out", Type::U32, false, sp());
        let bb = f.add_block();
        assign(&mut f, bb, Place::local(x), Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::Const(ConstValue::F32(1.0)), rhs: Operand::Const(ConstValue::F32(2.0)) });
        assign(&mut f, bb, Place::local(x), Rvalue::Cast { kind: CastKind::BitsToF32, operand: Operand::copy_local(raw) });
        assign(&mut f, bb, Place::local(y), Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(x), rhs: Operand::Const(ConstValue::F32(0.0)) });
        assign(&mut f, bb, Place::local(out), Rvalue::Cast { kind: CastKind::F32ToBits, operand: Operand::copy_local(y) });
        f.block_mut(bb).set_term(ret_term(Operand::copy_local(out)));
        m.add_function(f);
    }

    // 4. f32_branch_phi_mix(flag: bool, raw: u32) -> u32
    {
        let mut f = Function::new("f32_branch_phi_mix", Type::U32, sp());
        f.is_pub = true;
        let flag = f.add_param("flag", Type::Bool, false, sp());
        let raw = f.add_param("raw", Type::U32, false, sp());
        let x = f.add_local("x", Type::F32, true, sp());
        let y = f.add_local("y", Type::F32, false, sp());
        let out = f.add_local("out", Type::U32, false, sp());
        let b0 = f.add_block();
        let b_then = f.add_block();
        let b_else = f.add_block();
        let b_merge = f.add_block();
        assign(&mut f, b0, Place::local(x), Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::Const(ConstValue::F32(1.0)), rhs: Operand::Const(ConstValue::F32(2.0)) });
        f.block_mut(b0).set_term(Terminator::Branch { cond: Operand::copy_local(flag), then_block: b_then, else_block: b_else, span: sp() });
        assign(&mut f, b_then, Place::local(x), Rvalue::Cast { kind: CastKind::BitsToF32, operand: Operand::copy_local(raw) });
        f.block_mut(b_then).set_term(Terminator::Goto(b_merge));
        f.block_mut(b_else).set_term(Terminator::Goto(b_merge));
        assign(&mut f, b_merge, Place::local(y), Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(x), rhs: Operand::Const(ConstValue::F32(0.0)) });
        assign(&mut f, b_merge, Place::local(out), Rvalue::Cast { kind: CastKind::F32ToBits, operand: Operand::copy_local(y) });
        f.block_mut(b_merge).set_term(ret_term(Operand::copy_local(out)));
        m.add_function(f);
    }

    // 5. f32_loop_backedge_poison(iters: u32, raw: u32) -> u32
    {
        let mut f = Function::new("f32_loop_backedge_poison", Type::U32, sp());
        f.is_pub = true;
        let iters = f.add_param("iters", Type::U32, false, sp());
        let raw = f.add_param("raw", Type::U32, false, sp());
        let i = f.add_local("i", Type::U32, true, sp());
        let x = f.add_local("x", Type::F32, true, sp());
        let y = f.add_local("y", Type::F32, true, sp());
        let cond = f.add_local("cond", Type::Bool, false, sp());
        let out = f.add_local("out", Type::U32, false, sp());
        let b0 = f.add_block();
        let b_hdr = f.add_block();
        let b_body = f.add_block();
        let b_exit = f.add_block();
        assign(&mut f, b0, Place::local(i), Rvalue::Use(Operand::Const(ConstValue::U32(0))));
        assign(&mut f, b0, Place::local(x), Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::Const(ConstValue::F32(1.0)), rhs: Operand::Const(ConstValue::F32(0.0)) });
        f.block_mut(b0).set_term(Terminator::Goto(b_hdr));
        assign(&mut f, b_hdr, Place::local(y), Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(x), rhs: Operand::Const(ConstValue::F32(0.0)) });
        assign(&mut f, b_hdr, Place::local(cond), Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::copy_local(iters) });
        f.block_mut(b_hdr).set_term(Terminator::Branch { cond: Operand::copy_local(cond), then_block: b_body, else_block: b_exit, span: sp() });
        assign(&mut f, b_body, Place::local(x), Rvalue::Cast { kind: CastKind::BitsToF32, operand: Operand::copy_local(raw) });
        assign(&mut f, b_body, Place::local(i), Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) });
        f.block_mut(b_body).set_term(Terminator::Goto(b_hdr));
        assign(&mut f, b_exit, Place::local(out), Rvalue::Cast { kind: CastKind::F32ToBits, operand: Operand::copy_local(y) });
        f.block_mut(b_exit).set_term(ret_term(Operand::copy_local(out)));
        m.add_function(f);
    }

    // 6. f32_fneg_then_add(raw: u32) -> u32
    {
        let mut f = Function::new("f32_fneg_then_add", Type::U32, sp());
        f.is_pub = true;
        let raw = f.add_param("raw", Type::U32, false, sp());
        let x0 = f.add_local("x0", Type::F32, false, sp());
        let x1 = f.add_local("x1", Type::F32, false, sp());
        let y = f.add_local("y", Type::F32, false, sp());
        let z = f.add_local("z", Type::F32, false, sp());
        let out = f.add_local("out", Type::U32, false, sp());
        let bb = f.add_block();
        assign(&mut f, bb, Place::local(x0), Rvalue::Cast { kind: CastKind::BitsToF32, operand: Operand::copy_local(raw) });
        assign(&mut f, bb, Place::local(x1), Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(x0), rhs: Operand::Const(ConstValue::F32(0.0)) });
        assign(&mut f, bb, Place::local(y), Rvalue::UnaryOp { op: UnOp::FNeg, operand: Operand::copy_local(x1) });
        assign(&mut f, bb, Place::local(z), Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(y), rhs: Operand::Const(ConstValue::F32(0.0)) });
        assign(&mut f, bb, Place::local(out), Rvalue::Cast { kind: CastKind::F32ToBits, operand: Operand::copy_local(z) });
        f.block_mut(bb).set_term(ret_term(Operand::copy_local(out)));
        m.add_function(f);
    }

    // 7. f32_fneg_raw_bits(raw: u32) -> u32
    {
        let mut f = Function::new("f32_fneg_raw_bits", Type::U32, sp());
        f.is_pub = true;
        let raw = f.add_param("raw", Type::U32, false, sp());
        let x = f.add_local("x", Type::F32, false, sp());
        let y = f.add_local("y", Type::F32, false, sp());
        let out = f.add_local("out", Type::U32, false, sp());
        let bb = f.add_block();
        assign(&mut f, bb, Place::local(x), Rvalue::Cast { kind: CastKind::BitsToF32, operand: Operand::copy_local(raw) });
        assign(&mut f, bb, Place::local(y), Rvalue::UnaryOp { op: UnOp::FNeg, operand: Operand::copy_local(x) });
        assign(&mut f, bb, Place::local(out), Rvalue::Cast { kind: CastKind::F32ToBits, operand: Operand::copy_local(y) });
        f.block_mut(bb).set_term(ret_term(Operand::copy_local(out)));
        m.add_function(f);
    }

    // 8. f32_div_raw(a: u32, b: u32) -> u32
    {
        let mut f = Function::new("f32_div_raw", Type::U32, sp());
        f.is_pub = true;
        let a = f.add_param("a", Type::U32, false, sp());
        let b = f.add_param("b", Type::U32, false, sp());
        let fa = f.add_local("fa", Type::F32, false, sp());
        let fb = f.add_local("fb", Type::F32, false, sp());
        let y = f.add_local("y", Type::F32, false, sp());
        let out = f.add_local("out", Type::U32, false, sp());
        let bb = f.add_block();
        assign(&mut f, bb, Place::local(fa), Rvalue::Cast { kind: CastKind::BitsToF32, operand: Operand::copy_local(a) });
        assign(&mut f, bb, Place::local(fb), Rvalue::Cast { kind: CastKind::BitsToF32, operand: Operand::copy_local(b) });
        assign(&mut f, bb, Place::local(y), Rvalue::BinaryOp { op: BinOp::FDiv, lhs: Operand::copy_local(fa), rhs: Operand::copy_local(fb) });
        assign(&mut f, bb, Place::local(out), Rvalue::Cast { kind: CastKind::F32ToBits, operand: Operand::copy_local(y) });
        f.block_mut(bb).set_term(ret_term(Operand::copy_local(out)));
        m.add_function(f);
    }

    // 9. f32_mul_raw(a: u32, b: u32) -> u32
    {
        let mut f = Function::new("f32_mul_raw", Type::U32, sp());
        f.is_pub = true;
        let a = f.add_param("a", Type::U32, false, sp());
        let b = f.add_param("b", Type::U32, false, sp());
        let fa = f.add_local("fa", Type::F32, false, sp());
        let fb = f.add_local("fb", Type::F32, false, sp());
        let y = f.add_local("y", Type::F32, false, sp());
        let out = f.add_local("out", Type::U32, false, sp());
        let bb = f.add_block();
        assign(&mut f, bb, Place::local(fa), Rvalue::Cast { kind: CastKind::BitsToF32, operand: Operand::copy_local(a) });
        assign(&mut f, bb, Place::local(fb), Rvalue::Cast { kind: CastKind::BitsToF32, operand: Operand::copy_local(b) });
        assign(&mut f, bb, Place::local(y), Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(fa), rhs: Operand::copy_local(fb) });
        assign(&mut f, bb, Place::local(out), Rvalue::Cast { kind: CastKind::F32ToBits, operand: Operand::copy_local(y) });
        f.block_mut(bb).set_term(ret_term(Operand::copy_local(out)));
        m.add_function(f);
    }

    // 10. f32_sqrt_raw(raw: u32) -> u32
    {
        let mut f = Function::new("f32_sqrt_raw", Type::U32, sp());
        f.is_pub = true;
        let raw = f.add_param("raw", Type::U32, false, sp());
        let x = f.add_local("x", Type::F32, false, sp());
        let y = f.add_local("y", Type::F32, false, sp());
        let out = f.add_local("out", Type::U32, false, sp());
        let bb = f.add_block();
        assign(&mut f, bb, Place::local(x), Rvalue::Cast { kind: CastKind::BitsToF32, operand: Operand::copy_local(raw) });
        assign(&mut f, bb, Place::local(y), Rvalue::UnaryOp { op: UnOp::FSqrt, operand: Operand::copy_local(x) });
        assign(&mut f, bb, Place::local(out), Rvalue::Cast { kind: CastKind::F32ToBits, operand: Operand::copy_local(y) });
        f.block_mut(bb).set_term(ret_term(Operand::copy_local(out)));
        m.add_function(f);
    }

    // 11. f32_ref_mutate_poison(raw: u32) -> u32
    {
        let mut f = Function::new("f32_ref_mutate_poison", Type::U32, sp());
        f.is_pub = true;
        let raw = f.add_param("raw", Type::U32, false, sp());
        let x = f.add_local("x", Type::F32, true, sp());
        let r = f.add_local("r", Type::Ref { mutable: true, inner: Box::new(Type::F32) }, false, sp());
        let y = f.add_local("y", Type::F32, false, sp());
        let out = f.add_local("out", Type::U32, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        assign(&mut f, b0, Place::local(x), Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::Const(ConstValue::F32(1.0)), rhs: Operand::Const(ConstValue::F32(2.0)) });
        assign(&mut f, b0, Place::local(r), Rvalue::Borrow { mutable: true, place: Place::local(x) });
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(id_mut_f32),
            args: vec![Operand::copy_local(r), Operand::copy_local(raw)],
            dst: None,
            next: b1,
            span: sp(),
        });
        assign(&mut f, b1, Place::local(y), Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(x), rhs: Operand::Const(ConstValue::F32(0.0)) });
        assign(&mut f, b1, Place::local(out), Rvalue::Cast { kind: CastKind::F32ToBits, operand: Operand::copy_local(y) });
        f.block_mut(b1).set_term(ret_term(Operand::copy_local(out)));
        m.add_function(f);
    }

    // 12. f32_struct_roundtrip_poison(raw: u32) -> u32
    {
        let mut f = Function::new("f32_struct_roundtrip_poison", Type::U32, sp());
        f.is_pub = true;
        let raw = f.add_param("raw", Type::U32, false, sp());
        let init = f.add_local("init", Type::F32, false, sp());
        let bx = f.add_local("bx", Type::Struct(s_box), true, sp());
        let bad = f.add_local("bad", Type::F32, false, sp());
        let rd = f.add_local("rd", Type::F32, false, sp());
        let y = f.add_local("y", Type::F32, false, sp());
        let out = f.add_local("out", Type::U32, false, sp());
        let bb = f.add_block();
        assign(&mut f, bb, Place::local(init), Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::Const(ConstValue::F32(1.0)), rhs: Operand::Const(ConstValue::F32(2.0)) });
        assign(&mut f, bb, Place::local(bx), Rvalue::Aggregate { kind: AggregateKind::Struct(s_box), operands: vec![Operand::copy_local(init)] });
        assign(&mut f, bb, Place::local(bad), Rvalue::Cast { kind: CastKind::BitsToF32, operand: Operand::copy_local(raw) });
        assign(&mut f, bb, Place::local(bx).field(0), Rvalue::Use(Operand::copy_local(bad)));
        assign(&mut f, bb, Place::local(rd), Rvalue::Use(Operand::Copy(Place::local(bx).field(0))));
        assign(&mut f, bb, Place::local(y), Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(rd), rhs: Operand::Const(ConstValue::F32(0.0)) });
        assign(&mut f, bb, Place::local(out), Rvalue::Cast { kind: CastKind::F32ToBits, operand: Operand::copy_local(y) });
        f.block_mut(bb).set_term(ret_term(Operand::copy_local(out)));
        m.add_function(f);
    }

    // 13. f32_extern_call_poison(raw: u32) -> u32
    {
        let mut f_ext_stub = Function::new("c_raw_nan_f32", Type::F32, sp());
        let _ = f_ext_stub.add_param("raw", Type::U32, false, sp());
        f_ext_stub.extern_c = Some(ext_f32);
        let id_ext = m.add_function(f_ext_stub);

        let mut f = Function::new("f32_extern_call_poison", Type::U32, sp());
        f.is_pub = true;
        let raw = f.add_param("raw", Type::U32, false, sp());
        let x = f.add_local("x", Type::F32, false, sp());
        let y = f.add_local("y", Type::F32, false, sp());
        let out = f.add_local("out", Type::U32, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(id_ext),
            args: vec![Operand::copy_local(raw)],
            dst: Some(Place::local(x)),
            next: b1,
            span: sp(),
        });
        assign(&mut f, b1, Place::local(y), Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(x), rhs: Operand::Const(ConstValue::F32(0.0)) });
        assign(&mut f, b1, Place::local(out), Rvalue::Cast { kind: CastKind::F32ToBits, operand: Operand::copy_local(y) });
        f.block_mut(b1).set_term(ret_term(Operand::copy_local(out)));
        m.add_function(f);
    }

    // 14. f64_to_f32_add(raw: u64) -> u32
    {
        let mut f = Function::new("f64_to_f32_add", Type::U32, sp());
        f.is_pub = true;
        let raw = f.add_param("raw", Type::U64, false, sp());
        let d = f.add_local("d", Type::F64, false, sp());
        let x = f.add_local("x", Type::F32, false, sp());
        let y = f.add_local("y", Type::F32, false, sp());
        let out = f.add_local("out", Type::U32, false, sp());
        let bb = f.add_block();
        assign(&mut f, bb, Place::local(d), Rvalue::Cast { kind: CastKind::BitsToF64, operand: Operand::copy_local(raw) });
        assign(&mut f, bb, Place::local(x), Rvalue::Cast { kind: CastKind::F64ToF32, operand: Operand::copy_local(d) });
        assign(&mut f, bb, Place::local(y), Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(x), rhs: Operand::Const(ConstValue::F32(0.0)) });
        assign(&mut f, bb, Place::local(out), Rvalue::Cast { kind: CastKind::F32ToBits, operand: Operand::copy_local(y) });
        f.block_mut(bb).set_term(ret_term(Operand::copy_local(out)));
        m.add_function(f);
    }

    // 15. f64_add_raw(raw: u64) -> u64
    {
        let mut f = Function::new("f64_add_raw", Type::U64, sp());
        f.is_pub = true;
        let raw = f.add_param("raw", Type::U64, false, sp());
        let x = f.add_local("x", Type::F64, false, sp());
        let y = f.add_local("y", Type::F64, false, sp());
        let out = f.add_local("out", Type::U64, false, sp());
        let bb = f.add_block();
        assign(&mut f, bb, Place::local(x), Rvalue::Cast { kind: CastKind::BitsToF64, operand: Operand::copy_local(raw) });
        assign(&mut f, bb, Place::local(y), Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(x), rhs: Operand::Const(ConstValue::F64(0.0)) });
        assign(&mut f, bb, Place::local(out), Rvalue::Cast { kind: CastKind::F64ToBits, operand: Operand::copy_local(y) });
        f.block_mut(bb).set_term(ret_term(Operand::copy_local(out)));
        m.add_function(f);
    }

    // 16. f64_loop_backedge_poison(iters: u32, raw: u64) -> u64
    {
        let mut f = Function::new("f64_loop_backedge_poison", Type::U64, sp());
        f.is_pub = true;
        let iters = f.add_param("iters", Type::U32, false, sp());
        let raw = f.add_param("raw", Type::U64, false, sp());
        let i = f.add_local("i", Type::U32, true, sp());
        let x = f.add_local("x", Type::F64, true, sp());
        let y = f.add_local("y", Type::F64, true, sp());
        let cond = f.add_local("cond", Type::Bool, false, sp());
        let out = f.add_local("out", Type::U64, false, sp());
        let b0 = f.add_block();
        let b_hdr = f.add_block();
        let b_body = f.add_block();
        let b_exit = f.add_block();
        assign(&mut f, b0, Place::local(i), Rvalue::Use(Operand::Const(ConstValue::U32(0))));
        assign(&mut f, b0, Place::local(x), Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::Const(ConstValue::F64(1.0)), rhs: Operand::Const(ConstValue::F64(0.0)) });
        f.block_mut(b0).set_term(Terminator::Goto(b_hdr));
        assign(&mut f, b_hdr, Place::local(y), Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(x), rhs: Operand::Const(ConstValue::F64(0.0)) });
        assign(&mut f, b_hdr, Place::local(cond), Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::copy_local(iters) });
        f.block_mut(b_hdr).set_term(Terminator::Branch { cond: Operand::copy_local(cond), then_block: b_body, else_block: b_exit, span: sp() });
        assign(&mut f, b_body, Place::local(x), Rvalue::Cast { kind: CastKind::BitsToF64, operand: Operand::copy_local(raw) });
        assign(&mut f, b_body, Place::local(i), Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) });
        f.block_mut(b_body).set_term(Terminator::Goto(b_hdr));
        assign(&mut f, b_exit, Place::local(out), Rvalue::Cast { kind: CastKind::F64ToBits, operand: Operand::copy_local(y) });
        f.block_mut(b_exit).set_term(ret_term(Operand::copy_local(out)));
        m.add_function(f);
    }

    // 17. f64_ref_mutate_poison(raw: u64) -> u64
    {
        let mut f = Function::new("f64_ref_mutate_poison", Type::U64, sp());
        f.is_pub = true;
        let raw = f.add_param("raw", Type::U64, false, sp());
        let x = f.add_local("x", Type::F64, true, sp());
        let r = f.add_local("r", Type::Ref { mutable: true, inner: Box::new(Type::F64) }, false, sp());
        let y = f.add_local("y", Type::F64, false, sp());
        let out = f.add_local("out", Type::U64, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        assign(&mut f, b0, Place::local(x), Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::Const(ConstValue::F64(1.0)), rhs: Operand::Const(ConstValue::F64(2.0)) });
        assign(&mut f, b0, Place::local(r), Rvalue::Borrow { mutable: true, place: Place::local(x) });
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(id_mut_f64),
            args: vec![Operand::copy_local(r), Operand::copy_local(raw)],
            dst: None,
            next: b1,
            span: sp(),
        });
        assign(&mut f, b1, Place::local(y), Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(x), rhs: Operand::Const(ConstValue::F64(0.0)) });
        assign(&mut f, b1, Place::local(out), Rvalue::Cast { kind: CastKind::F64ToBits, operand: Operand::copy_local(y) });
        f.block_mut(b1).set_term(ret_term(Operand::copy_local(out)));
        m.add_function(f);
    }

    // 18. f64_fneg_then_add(raw: u64) -> u64
    {
        let mut f = Function::new("f64_fneg_then_add", Type::U64, sp());
        f.is_pub = true;
        let raw = f.add_param("raw", Type::U64, false, sp());
        let x0 = f.add_local("x0", Type::F64, false, sp());
        let x1 = f.add_local("x1", Type::F64, false, sp());
        let y = f.add_local("y", Type::F64, false, sp());
        let z = f.add_local("z", Type::F64, false, sp());
        let out = f.add_local("out", Type::U64, false, sp());
        let bb = f.add_block();
        assign(&mut f, bb, Place::local(x0), Rvalue::Cast { kind: CastKind::BitsToF64, operand: Operand::copy_local(raw) });
        assign(&mut f, bb, Place::local(x1), Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(x0), rhs: Operand::Const(ConstValue::F64(0.0)) });
        assign(&mut f, bb, Place::local(y), Rvalue::UnaryOp { op: UnOp::FNeg, operand: Operand::copy_local(x1) });
        assign(&mut f, bb, Place::local(z), Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(y), rhs: Operand::Const(ConstValue::F64(0.0)) });
        assign(&mut f, bb, Place::local(out), Rvalue::Cast { kind: CastKind::F64ToBits, operand: Operand::copy_local(z) });
        f.block_mut(bb).set_term(ret_term(Operand::copy_local(out)));
        m.add_function(f);
    }

    m
}

#[test]
fn blind_v02_canon_nan_elision_soundness_o0_and_o3() {
    let dir = TempDir::new("v02_nan");
    let m = build_nan_test_module();
    let harness = r#"
#include <stdint.h>
#include <stdio.h>
#include <string.h>

float c_raw_nan_f32(uint32_t bits) {
    float f;
    memcpy(&f, &bits, 4);
    return f;
}

extern uint32_t f32_add_raw(uint32_t);
extern uint32_t f32_add_two_raw(uint32_t, uint32_t);
extern uint32_t f32_same_block_overwrite(uint32_t);
extern uint32_t f32_branch_phi_mix(uint8_t, uint32_t);
extern uint32_t f32_loop_backedge_poison(uint32_t, uint32_t);
extern uint32_t f32_fneg_then_add(uint32_t);
extern uint32_t f32_fneg_raw_bits(uint32_t);
extern uint32_t f32_div_raw(uint32_t, uint32_t);
extern uint32_t f32_mul_raw(uint32_t, uint32_t);
extern uint32_t f32_sqrt_raw(uint32_t);
extern uint32_t f32_ref_mutate_poison(uint32_t);
extern uint32_t f32_struct_roundtrip_poison(uint32_t);
extern uint32_t f32_extern_call_poison(uint32_t);
extern uint32_t f64_to_f32_add(uint64_t);
extern uint64_t f64_add_raw(uint64_t);
extern uint64_t f64_loop_backedge_poison(uint32_t, uint64_t);
extern uint64_t f64_ref_mutate_poison(uint64_t);
extern uint64_t f64_fneg_then_add(uint64_t);

static int fails = 0;
static void check32(const char *name, uint32_t got, uint32_t want) {
    if (got != want) {
        fprintf(stderr, "FAIL %s: got=0x%08x want=0x%08x\n", name, got, want);
        fails++;
    }
}
static void check64(const char *name, uint64_t got, uint64_t want) {
    if (got != want) {
        fprintf(stderr, "FAIL %s: got=0x%016llx want=0x%016llx\n",
                name, (unsigned long long)got, (unsigned long long)want);
        fails++;
    }
}

int main(void) {
    const uint32_t C32 = 0x7fc00000u;
    const uint64_t C64 = 0x7ff8000000000000ULL;
    const uint32_t nans32[] = { 0x7f800001u, 0xffc00001u, 0x7fc01234u, 0xff800001u, 0x7fc00000u, 0xffc00000u };
    const uint64_t nans64[] = {
        0x7ff0000000000001ULL, 0xfff8000000000001ULL, 0x7ff8000000001234ULL,
        0xfff0000000000001ULL, 0x7ff8000000000000ULL, 0xfff8000000000000ULL
    };
    for (size_t i = 0; i < sizeof(nans32)/sizeof(nans32[0]); i++) {
        uint32_t n = nans32[i];
        check32("f32_add_raw", f32_add_raw(n), C32);
        check32("f32_same_block_overwrite", f32_same_block_overwrite(n), C32);
        check32("f32_branch_phi_mix(1)", f32_branch_phi_mix(1, n), C32);
        check32("f32_loop_backedge_poison(1)", f32_loop_backedge_poison(1, n), C32);
        check32("f32_loop_backedge_poison(3)", f32_loop_backedge_poison(3, n), C32);
        check32("f32_fneg_then_add", f32_fneg_then_add(n), C32);
        check32("f32_fneg_raw_bits", f32_fneg_raw_bits(n), n ^ 0x80000000u);
        check32("f32_mul_raw(0,nan)", f32_mul_raw(0x00000000u, n), C32);
        check32("f32_sqrt_raw(nan)", f32_sqrt_raw(n), C32);
        check32("f32_ref_mutate_poison", f32_ref_mutate_poison(n), C32);
        check32("f32_struct_roundtrip_poison", f32_struct_roundtrip_poison(n), C32);
        check32("f32_extern_call_poison", f32_extern_call_poison(n), C32);
    }
    for (size_t i = 0; i < sizeof(nans64)/sizeof(nans64[0]); i++) {
        uint64_t n = nans64[i];
        check32("f64_to_f32_add", f64_to_f32_add(n), C32);
        check64("f64_add_raw", f64_add_raw(n), C64);
        check64("f64_loop_backedge_poison(1)", f64_loop_backedge_poison(1, n), C64);
        check64("f64_loop_backedge_poison(3)", f64_loop_backedge_poison(3, n), C64);
        check64("f64_ref_mutate_poison", f64_ref_mutate_poison(n), C64);
        check64("f64_fneg_then_add", f64_fneg_then_add(n), C64);
    }
    // Special IEEE-754 edge cases and controls.
    check32("inf-inf", f32_add_two_raw(0x7f800000u, 0xff800000u), C32);
    check32("0/0", f32_div_raw(0x00000000u, 0x00000000u), C32);
    check32("0*inf", f32_mul_raw(0x00000000u, 0x7f800000u), C32);
    check32("sqrt(-1)", f32_sqrt_raw(0xbf800000u), C32);
    check32("sqrt(-0)", f32_sqrt_raw(0x80000000u), 0x80000000u);
    check32("-0+-0", f32_add_two_raw(0x80000000u, 0x80000000u), 0x80000000u);
    check32("-0+0", f32_add_two_raw(0x80000000u, 0x00000000u), 0x00000000u);
    check32("branch(0)", f32_branch_phi_mix(0, 0x7fc01234u), 0x40400000u);
    check32("loop(0)", f32_loop_backedge_poison(0, 0x7fc01234u), 0x3f800000u);
    check64("loop64(0)", f64_loop_backedge_poison(0, 0x7ff8000000001234ULL), 0x3ff0000000000000ULL);
    check32("f32_add_raw(1.5)", f32_add_raw(0x3fc00000u), 0x3fc00000u);
    check32("f32_fneg_raw(+0)", f32_fneg_raw_bits(0x00000000u), 0x80000000u);
    return fails ? 1 : 0;
}
"#;

    for opt in [OptLevel::O0, OptLevel::O3] {
        let opts = CodegenOptions {
            opt_level: opt,
            tree_shake: false,
            trap_mode: TrapMode::TrapCode,
            ..Default::default()
        };
        let emitted = emit_module(&m, &opts).expect("emit nan module");
        let bin = dir.path().join(format!("nan_{opt:?}"));
        compile_native(&emitted.llvm_ir, &bin, &opts, Some(harness))
            .expect("compile nan native");
        let out = Command::new(&bin).output().expect("run nan binary");
        assert!(
            out.status.success(),
            "nan binary failed at {opt:?}: status={:?} stderr={}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn blind_d09_depth_guard_direct_mutual_indirect_and_leaf() {
    let dir = TempDir::new("d09_depth");
    let mut m = Module::new("blind_d09_depth");
    let sig_ind = m.intern_sig(FuncSig {
        params: vec![Type::Func(slime_mir::FuncSigId(0)), Type::U32],
        ret: Type::U32,
    });
    let _ = sig_ind;

    // direct_rec(n: u32) -> u32
    let mut f_rec = Function::new("direct_rec", Type::U32, sp());
    f_rec.is_pub = true;
    let n = f_rec.add_param("n", Type::U32, false, sp());
    let cond = f_rec.add_local("c", Type::Bool, false, sp());
    let n1 = f_rec.add_local("n1", Type::U32, false, sp());
    let r = f_rec.add_local("r", Type::U32, false, sp());
    let b0 = f_rec.add_block();
    let b_rec = f_rec.add_block();
    let b_base = f_rec.add_block();
    let b_ret = f_rec.add_block();
    let id_rec = slime_mir::FuncId(0);
    assign(&mut f_rec, b0, Place::local(cond), Rvalue::BinaryOp { op: BinOp::Gt, lhs: Operand::copy_local(n), rhs: Operand::Const(ConstValue::U32(0)) });
    f_rec.block_mut(b0).set_term(Terminator::Branch { cond: Operand::copy_local(cond), then_block: b_rec, else_block: b_base, span: sp() });
    assign(&mut f_rec, b_rec, Place::local(n1), Rvalue::BinaryOp { op: BinOp::WrapSub, lhs: Operand::copy_local(n), rhs: Operand::Const(ConstValue::U32(1)) });
    f_rec.block_mut(b_rec).set_term(Terminator::Call {
        callee: Operand::FuncRef(id_rec),
        args: vec![Operand::copy_local(n1)],
        dst: Some(Place::local(r)),
        next: b_ret,
        span: sp(),
    });
    assign(&mut f_rec, b_ret, Place::local(r), Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(r), rhs: Operand::Const(ConstValue::U32(1)) });
    f_rec.block_mut(b_ret).set_term(ret_term(Operand::copy_local(r)));
    f_rec.block_mut(b_base).set_term(ret_term(Operand::Const(ConstValue::U32(0))));
    m.add_function(f_rec);

    // ping(n) / pong(n) mutual recursion (FuncId 1 / FuncId 2)
    let id_ping = slime_mir::FuncId(1);
    let id_pong = slime_mir::FuncId(2);
    for (name, target) in [("ping", id_pong), ("pong", id_ping)] {
        let mut f = Function::new(name, Type::U32, sp());
        f.is_pub = true;
        let n = f.add_param("n", Type::U32, false, sp());
        let cond = f.add_local("c", Type::Bool, false, sp());
        let n1 = f.add_local("n1", Type::U32, false, sp());
        let r = f.add_local("r", Type::U32, false, sp());
        let b0 = f.add_block();
        let b_rec = f.add_block();
        let b_base = f.add_block();
        let b_ret = f.add_block();
        assign(&mut f, b0, Place::local(cond), Rvalue::BinaryOp { op: BinOp::Gt, lhs: Operand::copy_local(n), rhs: Operand::Const(ConstValue::U32(0)) });
        f.block_mut(b0).set_term(Terminator::Branch { cond: Operand::copy_local(cond), then_block: b_rec, else_block: b_base, span: sp() });
        assign(&mut f, b_rec, Place::local(n1), Rvalue::BinaryOp { op: BinOp::WrapSub, lhs: Operand::copy_local(n), rhs: Operand::Const(ConstValue::U32(1)) });
        f.block_mut(b_rec).set_term(Terminator::Call {
            callee: Operand::FuncRef(target),
            args: vec![Operand::copy_local(n1)],
            dst: Some(Place::local(r)),
            next: b_ret,
            span: sp(),
        });
        assign(&mut f, b_ret, Place::local(r), Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(r), rhs: Operand::Const(ConstValue::U32(1)) });
        f.block_mut(b_ret).set_term(ret_term(Operand::copy_local(r)));
        f.block_mut(b_base).set_term(ret_term(Operand::Const(ConstValue::U32(0))));
        m.add_function(f);
    }

    // indirect_rec(fn_ptr, n) (FuncId 3)
    let mut f_ind = Function::new("indirect_rec", Type::U32, sp());
    let fp = f_ind.add_param("fp", Type::Func(sig_ind), false, sp());
    let n = f_ind.add_param("n", Type::U32, false, sp());
    let cond = f_ind.add_local("c", Type::Bool, false, sp());
    let n1 = f_ind.add_local("n1", Type::U32, false, sp());
    let r = f_ind.add_local("r", Type::U32, false, sp());
    let b0 = f_ind.add_block();
    let b_rec = f_ind.add_block();
    let b_base = f_ind.add_block();
    let b_ret = f_ind.add_block();
    assign(&mut f_ind, b0, Place::local(cond), Rvalue::BinaryOp { op: BinOp::Gt, lhs: Operand::copy_local(n), rhs: Operand::Const(ConstValue::U32(0)) });
    f_ind.block_mut(b0).set_term(Terminator::Branch { cond: Operand::copy_local(cond), then_block: b_rec, else_block: b_base, span: sp() });
    assign(&mut f_ind, b_rec, Place::local(n1), Rvalue::BinaryOp { op: BinOp::WrapSub, lhs: Operand::copy_local(n), rhs: Operand::Const(ConstValue::U32(1)) });
    f_ind.block_mut(b_rec).set_term(Terminator::Call {
        callee: Operand::copy_local(fp),
        args: vec![Operand::copy_local(fp), Operand::copy_local(n1)],
        dst: Some(Place::local(r)),
        next: b_ret,
        span: sp(),
    });
    assign(&mut f_ind, b_ret, Place::local(r), Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(r), rhs: Operand::Const(ConstValue::U32(1)) });
    f_ind.block_mut(b_ret).set_term(ret_term(Operand::copy_local(r)));
    f_ind.block_mut(b_base).set_term(ret_term(Operand::Const(ConstValue::U32(0))));
    let id_ind = m.add_function(f_ind);

    // indirect_entry(n: u32) -> u32
    let mut f_ie = Function::new("indirect_entry", Type::U32, sp());
    f_ie.is_pub = true;
    let n = f_ie.add_param("n", Type::U32, false, sp());
    let r = f_ie.add_local("r", Type::U32, false, sp());
    let b0 = f_ie.add_block();
    let b1 = f_ie.add_block();
    f_ie.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(id_ind),
        args: vec![Operand::FuncRef(id_ind), Operand::copy_local(n)],
        dst: Some(Place::local(r)),
        next: b1,
        span: sp(),
    });
    f_ie.block_mut(b1).set_term(ret_term(Operand::copy_local(r)));
    m.add_function(f_ie);

    // leaf_sum(n: u32) -> u32 (call-free loop)
    let mut f_leaf = Function::new("leaf_sum", Type::U32, sp());
    f_leaf.is_pub = true;
    let n = f_leaf.add_param("n", Type::U32, false, sp());
    let i = f_leaf.add_local("i", Type::U32, true, sp());
    let acc = f_leaf.add_local("acc", Type::U32, true, sp());
    let cond = f_leaf.add_local("c", Type::Bool, false, sp());
    let b0 = f_leaf.add_block();
    let bh = f_leaf.add_block();
    let bb = f_leaf.add_block();
    let be = f_leaf.add_block();
    assign(&mut f_leaf, b0, Place::local(i), Rvalue::Use(Operand::Const(ConstValue::U32(0))));
    assign(&mut f_leaf, b0, Place::local(acc), Rvalue::Use(Operand::Const(ConstValue::U32(0))));
    f_leaf.block_mut(b0).set_term(Terminator::Goto(bh));
    assign(&mut f_leaf, bh, Place::local(cond), Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::copy_local(n) });
    f_leaf.block_mut(bh).set_term(Terminator::Branch { cond: Operand::copy_local(cond), then_block: bb, else_block: be, span: sp() });
    assign(&mut f_leaf, bb, Place::local(acc), Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(acc), rhs: Operand::copy_local(i) });
    assign(&mut f_leaf, bb, Place::local(i), Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) });
    f_leaf.block_mut(bb).set_term(Terminator::Goto(bh));
    f_leaf.block_mut(be).set_term(ret_term(Operand::copy_local(acc)));
    m.add_function(f_leaf);

    let harness = r#"
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

extern uint32_t direct_rec(uint32_t);
extern uint32_t ping(uint32_t);
extern uint32_t indirect_entry(uint32_t);
extern uint32_t leaf_sum(uint32_t);

int main(int argc, char **argv) {
    if (argc < 2) return 2;
    if (strcmp(argv[1], "ok") == 0) {
        if (direct_rec(10) != 10) return 10;
        if (ping(10) != 10) return 11;
        if (indirect_entry(10) != 10) return 12;
        if (leaf_sum(1000) != 499500u) return 13;
        return 0;
    }
    if (strcmp(argv[1], "direct") == 0) {
        printf("%u\n", direct_rec(2000));
        return 0;
    }
    if (strcmp(argv[1], "mutual") == 0) {
        printf("%u\n", ping(2000));
        return 0;
    }
    if (strcmp(argv[1], "indirect") == 0) {
        printf("%u\n", indirect_entry(2000));
        return 0;
    }
    return 3;
}
"#;

    let opts = CodegenOptions {
        opt_level: OptLevel::O3,
        tree_shake: false,
        trap_mode: TrapMode::TrapCode,
        ..Default::default()
    };
    let emitted = emit_module(&m, &opts).expect("emit depth module");
    let bin = dir.path().join("depth_bin");
    compile_native(&emitted.llvm_ir, &bin, &opts, Some(harness)).expect("compile depth native");

    let ok = Command::new(&bin).arg("ok").output().expect("run ok");
    assert!(ok.status.success(), "ok failed: {:?} {}", ok.status, String::from_utf8_lossy(&ok.stderr));

    for mode in ["direct", "mutual", "indirect"] {
        let out = Command::new(&bin).arg(mode).output().expect("run trap case");
        assert!(
            !out.status.success(),
            "depth guard failed to trap for mode={mode} (stdout={})",
            String::from_utf8_lossy(&out.stdout)
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.to_lowercase().contains("stack") || stderr.contains("overflow") || out.status.code() != Some(0),
            "unexpected trap output for mode={mode}: status={:?} stderr={stderr}",
            out.status
        );
    }
    let _ = TrapCode::OutOfMemory;
}

#[test]
fn blind_d09_columns_push_growth_narrow_and_wide() {
    let dir = TempDir::new("d09_cols");
    let mut m = Module::new("blind_d09_cols");

    // 1. narrow u8 buffer (elem size <= 16, 1 column) tested via TableNew/TableInsert
    let t_u8 = slime_mir::ElemTypeId(0);
    m.table_types.push(TableTypeDef {
        buffer: Some(BufferLayout { narrow_bits: Some(8) }),
        id: t_u8,
        name: "BufU8".to_owned(),
        elem_ty: Type::U32,
    });
    let tbl_u8 = m.add_table("buf_u8", t_u8);
    // 2. 2-column struct (size 16)
    let s2 = m.add_struct(StructDef {
        id: slime_mir::StructId(0),
        name: "S2".to_owned(),
        fields: vec![
            FieldDef { name: "a".to_owned(), ty: Type::U64, span: sp(), default_value: None },
            FieldDef { name: "b".to_owned(), ty: Type::U64, span: sp(), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let t_s2 = m.add_table_type("CS2", Type::Struct(s2));
    // 3. 4-column struct (size 16)
    let s4 = m.add_struct(StructDef {
        id: slime_mir::StructId(1),
        name: "S4".to_owned(),
        fields: (0..4).map(|k| FieldDef { name: format!("f{k}"), ty: Type::U32, span: sp(), default_value: None }).collect(),
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let t_s4 = m.add_table_type("CS4", Type::Struct(s4));
    // 4. 5-column struct (size 20 > 16)
    let s5 = m.add_struct(StructDef {
        id: slime_mir::StructId(2),
        name: "S5".to_owned(),
        fields: (0..5).map(|k| FieldDef { name: format!("f{k}"), ty: Type::U32, span: sp(), default_value: None }).collect(),
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let t_s5 = m.add_table_type("CS5", Type::Struct(s5));
    // 5. 3-column wide struct (size 24 > 16)
    let s3w = m.add_struct(StructDef {
        id: slime_mir::StructId(3),
        name: "S3W".to_owned(),
        fields: (0..3).map(|k| FieldDef { name: format!("f{k}"), ty: Type::U64, span: sp(), default_value: None }).collect(),
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let t_s3w = m.add_table_type("CS3W", Type::Struct(s3w));

    // Push `n` items (0..n) and sum all fields to verify every byte survived growth.
    fn add_cols_test(
        m: &mut Module,
        name: &str,
        elem_type: slime_mir::ElemTypeId,
        struct_id: Option<slime_mir::StructId>,
        field_tys: &[Type],
    ) {
        let mut f = Function::new(name, Type::U64, sp());
        f.is_pub = true;
        let n = f.add_param("n", Type::U32, false, sp());
        let cols = f.add_local("cols", Type::Columns(elem_type), true, sp());
        let i = f.add_local("i", Type::U32, true, sp());
        let c = f.add_local("c", Type::Bool, false, sp());
        let sum = f.add_local("sum", Type::U64, true, sp());
        let elem_ty = match struct_id {
            Some(sid) => Type::Struct(sid),
            None => field_tys[0].clone(),
        };
        let row = f.add_local("row", elem_ty.clone(), false, sp());
        let got = f.add_local("got", elem_ty, false, sp());
        let b0 = f.add_block();
        let bp_hdr = f.add_block();
        let bp_body = f.add_block();
        let bv_hdr = f.add_block();
        let bv_body = f.add_block();
        let be = f.add_block();

        assign(&mut f, b0, Place::local(cols), Rvalue::ColumnsNew { elem_type, capacity: Operand::Const(ConstValue::U32(0)) });
        assign(&mut f, b0, Place::local(i), Rvalue::Use(Operand::Const(ConstValue::U32(0))));
        assign(&mut f, b0, Place::local(sum), Rvalue::Use(Operand::Const(ConstValue::U64(0))));
        f.block_mut(b0).set_term(Terminator::Goto(bp_hdr));

        assign(&mut f, bp_hdr, Place::local(c), Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::copy_local(n) });
        f.block_mut(bp_hdr).set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: bp_body, else_block: bv_hdr, span: sp() });
        if let Some(sid) = struct_id {
            let mut ops = Vec::new();
            for (k, ft) in field_tys.iter().enumerate() {
                let fl = f.add_local(format!("pf{k}"), ft.clone(), false, sp());
                let mixed = f.add_local(format!("pm{k}"), Type::U32, false, sp());
                assign(&mut f, bp_body, Place::local(mixed), Rvalue::BinaryOp {
                    op: BinOp::WrapAdd,
                    lhs: Operand::copy_local(i),
                    rhs: Operand::Const(ConstValue::U32((k as u32 + 1) * 17)),
                });
                if *ft == Type::U64 {
                    assign(&mut f, bp_body, Place::local(fl), Rvalue::Cast { kind: CastKind::U32ToU64, operand: Operand::copy_local(mixed) });
                } else {
                    assign(&mut f, bp_body, Place::local(fl), Rvalue::Use(Operand::copy_local(mixed)));
                }
                ops.push(Operand::copy_local(fl));
            }
            assign(&mut f, bp_body, Place::local(row), Rvalue::Aggregate { kind: AggregateKind::Struct(sid), operands: ops });
        } else {
            let bval = f.add_local("bv", Type::U32, false, sp());
            assign(&mut f, bp_body, Place::local(bval), Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(0xff)) });
            assign(&mut f, bp_body, Place::local(row), Rvalue::Use(Operand::copy_local(bval)));
        }
        f.block_mut(bp_body).push(Statement::ColumnsPush { columns: Place::local(cols), value: Operand::copy_local(row), span: sp() });
        assign(&mut f, bp_body, Place::local(i), Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) });
        f.block_mut(bp_body).set_term(Terminator::Goto(bp_hdr));

        // Verify readback. Note: reset i=0 via a separate init block.
        let _ = bv_hdr;
        let b_reset = f.add_block();
        f.block_mut(bp_hdr).set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: bp_body, else_block: b_reset, span: sp() });
        assign(&mut f, b_reset, Place::local(i), Rvalue::Use(Operand::Const(ConstValue::U32(0))));
        let len_l = f.add_local("len", Type::U32, false, sp());
        assign(&mut f, b_reset, Place::local(len_l), Rvalue::ColumnsLen { columns: Place::local(cols) });
        let len64 = f.add_local("len64", Type::U64, false, sp());
        assign(&mut f, b_reset, Place::local(len64), Rvalue::Cast { kind: CastKind::U32ToU64, operand: Operand::copy_local(len_l) });
        assign(&mut f, b_reset, Place::local(sum), Rvalue::Use(Operand::copy_local(len64)));
        f.block_mut(b_reset).set_term(Terminator::Goto(bv_hdr));

        assign(&mut f, bv_hdr, Place::local(c), Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::copy_local(n) });
        f.block_mut(bv_hdr).set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: bv_body, else_block: be, span: sp() });
        assign(&mut f, bv_body, Place::local(got), Rvalue::ColumnsGetAt { columns: Place::local(cols), index: Operand::copy_local(i) });
        if struct_id.is_some() {
            for (k, ft) in field_tys.iter().enumerate() {
                let gv = f.add_local(format!("gv{k}"), ft.clone(), false, sp());
                assign(&mut f, bv_body, Place::local(gv), Rvalue::Use(Operand::Copy(Place::local(got).field(k as u32))));
                let g64 = f.add_local(format!("g64_{k}"), Type::U64, false, sp());
                if *ft == Type::U64 {
                    assign(&mut f, bv_body, Place::local(g64), Rvalue::Use(Operand::copy_local(gv)));
                } else {
                    assign(&mut f, bv_body, Place::local(g64), Rvalue::Cast { kind: CastKind::U32ToU64, operand: Operand::copy_local(gv) });
                }
                assign(&mut f, bv_body, Place::local(sum), Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(sum), rhs: Operand::copy_local(g64) });
            }
        } else {
            let g64 = f.add_local("g64", Type::U64, false, sp());
            assign(&mut f, bv_body, Place::local(g64), Rvalue::Cast { kind: CastKind::U32ToU64, operand: Operand::copy_local(got) });
            assign(&mut f, bv_body, Place::local(sum), Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(sum), rhs: Operand::copy_local(g64) });
        }
        assign(&mut f, bv_body, Place::local(i), Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) });
        f.block_mut(bv_body).set_term(Terminator::Goto(bv_hdr));

        f.block_mut(be).set_term(ret_term(Operand::copy_local(sum)));
        m.add_function(f);
    }

    // Test narrow u8 contiguous buffer (TableNew + TableInsert + TableGetAt)
    {
        let mut f = Function::new("test_buf_u8", Type::U64, sp());
        f.is_pub = true;
        let n = f.add_param("n", Type::U32, false, sp());
        let tbl = f.add_local("tbl", Type::Table(t_u8), true, sp());
        let i = f.add_local("i", Type::U32, true, sp());
        let c = f.add_local("c", Type::Bool, false, sp());
        let sum = f.add_local("sum", Type::U64, true, sp());
        let bval = f.add_local("bv", Type::U32, false, sp());
        let h = f.add_local("h", Type::Handle(tbl_u8), false, sp());
        let got = f.add_local("got", Type::U32, false, sp());
        let g64 = f.add_local("g64", Type::U64, false, sp());
        let len_l = f.add_local("len", Type::U32, false, sp());
        let len64 = f.add_local("len64", Type::U64, false, sp());
        let b0 = f.add_block();
        let bp_hdr = f.add_block();
        let bp_body = f.add_block();
        let b_reset = f.add_block();
        let bv_hdr = f.add_block();
        let bv_body = f.add_block();
        let be = f.add_block();
        assign(&mut f, b0, Place::local(tbl), Rvalue::TableNew { table_id: tbl_u8, capacity: Operand::Const(ConstValue::U32(0)) });
        assign(&mut f, b0, Place::local(i), Rvalue::Use(Operand::Const(ConstValue::U32(0))));
        assign(&mut f, b0, Place::local(sum), Rvalue::Use(Operand::Const(ConstValue::U64(0))));
        f.block_mut(b0).set_term(Terminator::Goto(bp_hdr));
        assign(&mut f, bp_hdr, Place::local(c), Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::copy_local(n) });
        f.block_mut(bp_hdr).set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: bp_body, else_block: b_reset, span: sp() });
        assign(&mut f, bp_body, Place::local(bval), Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(0xff)) });
        assign(&mut f, bp_body, Place::local(h), Rvalue::TableInsert { table: Place::local(tbl), value: Operand::copy_local(bval) });
        assign(&mut f, bp_body, Place::local(i), Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) });
        f.block_mut(bp_body).set_term(Terminator::Goto(bp_hdr));
        assign(&mut f, b_reset, Place::local(i), Rvalue::Use(Operand::Const(ConstValue::U32(0))));
        assign(&mut f, b_reset, Place::local(len_l), Rvalue::TableLen { table: Place::local(tbl) });
        assign(&mut f, b_reset, Place::local(len64), Rvalue::Cast { kind: CastKind::U32ToU64, operand: Operand::copy_local(len_l) });
        assign(&mut f, b_reset, Place::local(sum), Rvalue::Use(Operand::copy_local(len64)));
        f.block_mut(b_reset).set_term(Terminator::Goto(bv_hdr));
        assign(&mut f, bv_hdr, Place::local(c), Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::copy_local(n) });
        f.block_mut(bv_hdr).set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: bv_body, else_block: be, span: sp() });
        assign(&mut f, bv_body, Place::local(got), Rvalue::TableGetAt { table: Place::local(tbl), dense_index: Operand::copy_local(i) });
        assign(&mut f, bv_body, Place::local(g64), Rvalue::Cast { kind: CastKind::U32ToU64, operand: Operand::copy_local(got) });
        assign(&mut f, bv_body, Place::local(sum), Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(sum), rhs: Operand::copy_local(g64) });
        assign(&mut f, bv_body, Place::local(i), Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) });
        f.block_mut(bv_body).set_term(Terminator::Goto(bv_hdr));
        f.block_mut(be).set_term(ret_term(Operand::copy_local(sum)));
        m.add_function(f);
    }
    add_cols_test(&mut m, "test_s2", t_s2, Some(s2), &[Type::U64, Type::U64]);
    add_cols_test(&mut m, "test_s4", t_s4, Some(s4), &[const { Type::U32 }; 4]);
    add_cols_test(&mut m, "test_s5", t_s5, Some(s5), &[const { Type::U32 }; 5]);
    add_cols_test(&mut m, "test_s3w", t_s3w, Some(s3w), &[const { Type::U64 }; 3]);

    let harness = r#"
#include <stdint.h>
#include <stdio.h>
extern uint64_t test_buf_u8(uint32_t);
extern uint64_t test_s2(uint32_t);
extern uint64_t test_s4(uint32_t);
extern uint64_t test_s5(uint32_t);
extern uint64_t test_s3w(uint32_t);

static uint64_t expected_struct(uint32_t n, uint32_t cols) {
    uint64_t s = n;
    for (uint32_t i = 0; i < n; i++) {
        for (uint32_t k = 0; k < cols; k++) s += (uint64_t)(i + (k + 1) * 17u);
    }
    return s;
}
int main(void) {
    const uint32_t n = 2000;
    uint64_t want_u8 = n;
    for (uint32_t i = 0; i < n; i++) want_u8 += (uint64_t)(i & 0xffu);
    if (test_buf_u8(n) != want_u8) { fprintf(stderr, "buf_u8 mismatch\n"); return 1; }
    if (test_s2(n) != expected_struct(n, 2)) { fprintf(stderr, "s2 mismatch\n"); return 2; }
    if (test_s4(n) != expected_struct(n, 4)) { fprintf(stderr, "s4 mismatch\n"); return 3; }
    if (test_s5(n) != expected_struct(n, 5)) { fprintf(stderr, "s5 mismatch\n"); return 4; }
    if (test_s3w(n) != expected_struct(n, 3)) { fprintf(stderr, "s3w mismatch\n"); return 5; }
    return 0;
}
"#;

    let opts = CodegenOptions {
        opt_level: OptLevel::O3,
        tree_shake: false,
        ..Default::default()
    };
    let emitted = emit_module(&m, &opts).expect("emit cols module");
    let bin = dir.path().join("cols_bin");
    compile_native(&emitted.llvm_ir, &bin, &opts, Some(harness)).expect("compile cols native");
    let out = Command::new(&bin).output().expect("run cols binary");
    assert!(out.status.success(), "cols failed: {:?} {}", out.status, String::from_utf8_lossy(&out.stderr));
}

#[test]
fn blind_v03_multiple_lanes_functions_emit_and_compile() {
    let dir = TempDir::new("v03_lanes");
    let mut m = Module::new("blind_v03_lanes");
    for name in ["lanes_a", "lanes_b"] {
        let mut f = Function::new(name, Type::F32, sp());
        f.is_pub = true;
        let a = f.add_param("a", Type::F32, false, sp());
        let b = f.add_param("b", Type::F32, false, sp());
        let r = f.add_local("r", Type::F32, false, sp());
        let bb = f.add_block();
        assign(&mut f, bb, Place::local(r), Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(a), rhs: Operand::copy_local(b) });
        f.block_mut(bb).set_term(ret_term(Operand::copy_local(r)));
        let id = m.add_function(f);
        m.lanes_metadata.insert(
            id,
            LanesMetadata {
                width_bits: Some(256),
                lanes: None,
                elem_bits: vec![32],
            },
        );
    }

    let harness = r#"
#include <stdio.h>
extern float lanes_a(float, float);
extern float lanes_b(float, float);
int main(void) {
    if (lanes_a(1.5f, 2.5f) != 4.0f) return 1;
    if (lanes_b(3.0f, 4.0f) != 7.0f) return 2;
    return 0;
}
"#;
    let opts = CodegenOptions {
        opt_level: OptLevel::O3,
        tree_shake: false,
        ..Default::default()
    };
    let emitted = emit_module(&m, &opts).expect("emit v03 lanes");
    assert!(!emitted.llvm_ir.contains("/Users/"), "emitted IR leaked host path");
    let bin = dir.path().join("lanes_bin");
    compile_native(&emitted.llvm_ir, &bin, &opts, Some(harness)).expect("compile v03 lanes");
    let out = Command::new(&bin).output().expect("run v03 lanes");
    assert!(out.status.success(), "lanes failed: {:?} {}", out.status, String::from_utf8_lossy(&out.stderr));
}

#[test]
fn blind_t07_release_dwarf_verifies_with_llvm_dwarfdump() {
    let dir = TempDir::new("t07_dwarf");
    let mut sm = SourceMap::new();
    let f1 = sm.add_file("mod_a.slime", "fn add_pair(a: i32, b: i32) -> i32 { a + b }\n").0;
    let f2 = sm.add_file("mod_b.slime", "fn main() -> i32 { add_pair(3, 4) }\n").0;

    let mut m = Module::new("blind_t07");
    let mut fa = Function::new("add_pair", Type::I32, Span::new(f1, 0, 45));
    let a = fa.add_param("a", Type::I32, false, Span::new(f1, 12, 18));
    let b = fa.add_param("b", Type::I32, false, Span::new(f1, 20, 26));
    let r = fa.add_local("r", Type::I32, false, Span::new(f1, 37, 42));
    let bba = fa.add_block();
    fa.block_mut(bba).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(a), rhs: Operand::copy_local(b) },
        span: Span::new(f1, 37, 42),
    });
    fa.block_mut(bba).set_term(Terminator::Return { value: Operand::copy_local(r), span: Span::new(f1, 37, 42) });
    let id_a = m.add_function(fa);

    let mut fm = Function::new("slime_entry", Type::I32, Span::new(f2, 0, 35));
    let res = fm.add_local("res", Type::I32, false, Span::new(f2, 19, 33));
    let b0 = fm.add_block();
    let b1 = fm.add_block();
    fm.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(id_a),
        args: vec![Operand::Const(ConstValue::I32(3)), Operand::Const(ConstValue::I32(4))],
        dst: Some(Place::local(res)),
        next: b1,
        span: Span::new(f2, 19, 33),
    });
    fm.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(res), span: Span::new(f2, 19, 33) });
    m.add_function(fm);

    let opts = CodegenOptions {
        opt_level: OptLevel::O3,
        tree_shake: false,
        ..Default::default()
    };
    let emitted = emit_module_with_sources(&m, &opts, Some(&sm)).expect("emit dwarf module");
    let ll = dir.path().join("t07.ll");
    let obj = dir.path().join("t07.o");
    std::fs::write(&ll, &emitted.llvm_ir).expect("write ll");
    let clang_out = Command::new("clang")
        .args(["-c", "-O3", "-x", "ir"])
        .arg(&ll)
        .args(["-o"])
        .arg(&obj)
        .output()
        .expect("run clang");
    assert!(
        clang_out.status.success(),
        "clang failed on debug IR: {}",
        String::from_utf8_lossy(&clang_out.stderr)
    );
    let verify = Command::new("llvm-dwarfdump")
        .args(["--verify"])
        .arg(&obj)
        .output();
    if let Ok(v) = verify {
        assert!(
            v.status.success(),
            "llvm-dwarfdump --verify failed:\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&v.stdout),
            String::from_utf8_lossy(&v.stderr)
        );
    }
}

#[test]
fn blind_w03_fork_gpu_emits_valid_ir_no_host_paths() {
    let dir = TempDir::new("w03_fgpu");
    let mut m = Module::new("blind_w03_fgpu");
    let s_world = m.add_struct(StructDef {
        id: slime_mir::StructId(0),
        name: "W".to_owned(),
        fields: vec![],
        is_copy: true,
        is_world: true,
        span: sp(),
    });
    let s_env = m.add_struct(StructDef {
        id: slime_mir::StructId(1),
        name: "Env".to_owned(),
        fields: vec![
            FieldDef { name: "w".to_owned(), ty: Type::Struct(s_world), span: sp(), default_value: None },
            FieldDef {
                name: "out".to_owned(),
                ty: Type::Slice { mutable: true, elem: Box::new(Type::F32) },
                span: sp(),
                default_value: None,
            },
        ],
        is_copy: false,
        is_world: false,
        span: sp(),
    });
    let mut f_map = Function::new("map_leaf", Type::Unit, sp());
    let _ = f_map.add_param("i", Type::U32, false, sp());
    let bb = f_map.add_block();
    f_map.block_mut(bb).set_term(ret_term(Operand::Const(ConstValue::Unit)));
    let id_map = m.add_function(f_map);

    let mut f_merge = Function::new("merge_fn", Type::Unit, sp());
    let bb = f_merge.add_block();
    f_merge.block_mut(bb).set_term(ret_term(Operand::Const(ConstValue::Unit)));
    let id_merge = m.add_function(f_merge);

    // Note: include an allocation so allocator.rs declares @malloc/@free (pre-existing gap in fork_gpu.rs).
    let mut f_alloc = Function::new("dummy_alloc", Type::Unit, sp());
    let _p = f_alloc.add_local("p", Type::Ref { mutable: true, inner: Box::new(Type::U32) }, false, sp());
    let bba = f_alloc.add_block();
    assign(&mut f_alloc, bba, Place::local(_p), Rvalue::Alloc { ty: Type::U32, count: Operand::Const(ConstValue::U32(4)) });
    f_alloc.block_mut(bba).set_term(ret_term(Operand::Const(ConstValue::Unit)));
    m.add_function(f_alloc);

    m.fork_gpu_kernels.push(ForkGpuKernel {
        map_leaf: id_map,
        merge: id_merge,
        kernel_fn: None,
        env_struct: s_env,
        world_field: 0,
        out_view_field: 1,
        capture_fields: vec![],
        msl_source: "kernel void k(device float* o [[buffer(0)]], uint i [[thread_position_in_grid]]) { o[i] = 1.0f; }".to_owned(),
        msl_entry: "k".to_owned(),
        workgroup_x: 64,
        world_bytes: 0,
        capture_bytes: vec![],
        out_bytes: 4,
    });

    for triple in ["arm64-apple-darwin", "x86_64-unknown-linux-gnu"] {
        let opts = CodegenOptions {
            target: Target::Native,
            native_triple: triple.to_owned(),
            tree_shake: false,
            ..Default::default()
        };
        let emitted = emit_module(&m, &opts).expect("emit fork_gpu IR");
        assert!(!emitted.llvm_ir.contains("/Users/"), "leaked host path for {triple}");
        if triple == host_triple() {
            let ll = dir.path().join("fgpu.ll");
            let obj = dir.path().join("fgpu.o");
            std::fs::write(&ll, &emitted.llvm_ir).expect("write fgpu ll");
            let clang_out = Command::new("clang")
                .args(["-c", "-x", "ir"])
                .arg(&ll)
                .args(["-o"])
                .arg(&obj)
                .output()
                .expect("clang fgpu");
            assert!(
                clang_out.status.success(),
                "clang failed on fork_gpu IR: {}",
                String::from_utf8_lossy(&clang_out.stderr)
            );
        }
    }
}
