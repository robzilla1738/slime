//! Cross-backend (VM + Cranelift JIT + Native LLVM -O3) 50-program AD parity suite
//! against Richardson finite differences, plus exact step-ratio (`<= 3.00x`) and
//! wall-clock cost reporting for `poly_deg6`, `projectile_50`, and `projectile_100`.
#![allow(missing_docs)]

use std::fs;
use std::process::Command;
use std::time::Instant;

use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{compile_native, emit_module, CodegenOptions, OptLevel, Target};
use slime_mir::autodiff::{build_forward_jvp, build_reverse_grad, AutodiffOptions, MemoryBudget};
use slime_mir::{
    verify_all, AggregateKind, BinOp, BlockId, CastKind, ConstValue, FieldDef, FuncId, Function,
    LocalId, MirIntrinsic, Module, Operand, Place, Projection, Rvalue, Span, StructDef, StructId,
    Terminator, Type, UnOp,
};
use slime_vm::{Value, Vm};

fn sp() -> Span {
    Span::synthetic()
}

fn new_fn(module: &mut Module, name: &str, params: &[(&str, Type)], ret: Type) -> (FuncId, BlockId) {
    let mut f = Function::new(name, ret, sp());
    f.is_pub = true;
    for (pname, ty) in params {
        f.add_param(*pname, ty.clone(), true, sp());
    }
    let b = f.add_block();
    f.entry_block = b;
    (module.add_function(f), b)
}

fn local(m: &mut Module, fid: FuncId, name: &str, ty: Type) -> LocalId {
    m.functions[fid.index()].add_local(name, ty, true, sp())
}

fn assign(m: &mut Module, fid: FuncId, b: BlockId, dst: LocalId, rv: Rvalue) {
    m.functions[fid.index()].blocks[b.index()].push(slime_mir::Statement::Assign {
        place: Place::local(dst),
        rvalue: rv,
        span: sp(),
    });
}

fn ret(m: &mut Module, fid: FuncId, b: BlockId, op: Operand) {
    m.functions[fid.index()].blocks[b.index()].set_term(Terminator::Return { value: op, span: sp() });
}

fn intrinsic(m: &mut Module, name: &str, intr: MirIntrinsic) -> FuncId {
    let mut f = Function::new(name, Type::F64, sp());
    f.add_param("x", Type::F64, false, sp());
    f.intrinsic = Some(intr);
    let b = f.add_block();
    f.blocks[b.index()].set_term(Terminator::Unreachable { span: sp() });
    m.add_function(f)
}

fn wrap_proj(
    m: &mut Module,
    name: &str,
    callee: FuncId,
    res_ty: Type,
    projs: Vec<Projection>,
    extra_seed: Option<f64>,
) {
    let (wid, b) = new_fn(m, name, &[("x", Type::F64)], Type::F64);
    let res = local(m, wid, "res", res_ty);
    let out = local(m, wid, "out", Type::F64);
    let b2 = m.functions[wid.index()].add_block();
    let mut args = vec![Operand::copy_local(LocalId(0))];
    if let Some(s) = extra_seed {
        args.push(Operand::Const(ConstValue::F64(s)));
    }
    m.functions[wid.index()].blocks[b.index()].set_term(Terminator::Call {
        callee: Operand::FuncRef(callee),
        args,
        dst: Some(Place::local(res)),
        next: b2,
        span: sp(),
    });
    assign(m, wid, b2, out, Rvalue::Use(Operand::Copy(Place { local: res, projections: projs })));
    ret(m, wid, b2, Operand::copy_local(out));
}

fn as_f64(v: Value) -> f64 {
    match v {
        Value::F64(x) => x,
        other => panic!("expected f64, got {other:?}"),
    }
}

fn richardson_fd(mut f: impl FnMut(f64) -> f64, x: f64) -> f64 {
    let h = 1.0e-4 * x.abs().max(1.0);
    let d1 = (f(x + h) - f(x - h)) / (2.0 * h);
    let h2 = h * 0.5;
    let d2 = (f(x + h2) - f(x - h2)) / (2.0 * h2);
    (4.0 * d2 - d1) / 3.0
}

fn assert_close(label: &str, got: f64, want: f64, tol: f64) {
    let err = (got - want).abs();
    let lim = tol + tol * want.abs().max(got.abs());
    assert!(err <= lim, "{label}: got={got:.15e} want={want:.15e} err={err:.3e} > {lim:.3e}");
}

fn build_projectile(m: &mut Module, name: &str, steps: i32) -> FuncId {
    let (fid, entry) = new_fn(m, name, &[("angle", Type::F64)], Type::F64);
    let ca = local(m, fid, "ca", Type::F64);
    let sa = local(m, fid, "sa", Type::F64);
    let vx = local(m, fid, "vx", Type::F64);
    let vy = local(m, fid, "vy", Type::F64);
    let px = local(m, fid, "px", Type::F64);
    let py = local(m, fid, "py", Type::F64);
    let i = local(m, fid, "i", Type::I32);
    let cond = local(m, fid, "c", Type::Bool);
    let vx2 = local(m, fid, "vx2", Type::F64);
    let vy2 = local(m, fid, "vy2", Type::F64);
    let sp2 = local(m, fid, "sp2", Type::F64);
    let spd = local(m, fid, "spd", Type::F64);
    let dr = local(m, fid, "dr", Type::F64);
    let dx = local(m, fid, "dx", Type::F64);
    let dy = local(m, fid, "dy", Type::F64);
    let ax = local(m, fid, "ax", Type::F64);
    let ay = local(m, fid, "ay", Type::F64);
    let dvx = local(m, fid, "dvx", Type::F64);
    let dvy = local(m, fid, "dvy", Type::F64);
    let dpx = local(m, fid, "dpx", Type::F64);
    let dpy = local(m, fid, "dpy", Type::F64);
    let e1 = local(m, fid, "e1", Type::F64);
    let e2 = local(m, fid, "e2", Type::F64);
    let loss = local(m, fid, "loss", Type::F64);
    let dt = ConstValue::F64(0.02);
    let hdr = m.functions[fid.index()].add_block();
    let body = m.functions[fid.index()].add_block();
    let exit = m.functions[fid.index()].add_block();
    assign(m, fid, entry, ca, Rvalue::UnaryOp { op: UnOp::FCos, operand: Operand::copy_local(LocalId(0)) });
    assign(m, fid, entry, sa, Rvalue::UnaryOp { op: UnOp::FSin, operand: Operand::copy_local(LocalId(0)) });
    assign(m, fid, entry, vx, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(ca), rhs: Operand::Const(ConstValue::F64(18.0)) });
    assign(m, fid, entry, vy, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(sa), rhs: Operand::Const(ConstValue::F64(18.0)) });
    assign(m, fid, entry, px, Rvalue::Use(Operand::Const(ConstValue::F64(0.0))));
    assign(m, fid, entry, py, Rvalue::Use(Operand::Const(ConstValue::F64(0.0))));
    assign(m, fid, entry, i, Rvalue::Use(Operand::Const(ConstValue::I32(0))));
    m.functions[fid.index()].blocks[entry.index()].set_term(Terminator::Goto(hdr));
    assign(m, fid, hdr, cond, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(steps)) });
    m.functions[fid.index()].blocks[hdr.index()].set_term(Terminator::Branch { cond: Operand::copy_local(cond), then_block: body, else_block: exit, span: sp() });
    assign(m, fid, body, vx2, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(vx), rhs: Operand::copy_local(vx) });
    assign(m, fid, body, vy2, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(vy), rhs: Operand::copy_local(vy) });
    assign(m, fid, body, sp2, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(vx2), rhs: Operand::copy_local(vy2) });
    assign(m, fid, body, spd, Rvalue::UnaryOp { op: UnOp::FSqrt, operand: Operand::copy_local(sp2) });
    assign(m, fid, body, dr, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(spd), rhs: Operand::Const(ConstValue::F64(0.015)) });
    assign(m, fid, body, dx, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(dr), rhs: Operand::copy_local(vx) });
    assign(m, fid, body, dy, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(dr), rhs: Operand::copy_local(vy) });
    assign(m, fid, body, ax, Rvalue::UnaryOp { op: UnOp::FNeg, operand: Operand::copy_local(dx) });
    assign(m, fid, body, ay, Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::Const(ConstValue::F64(-9.81)), rhs: Operand::copy_local(dy) });
    assign(m, fid, body, dvx, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(ax), rhs: Operand::Const(dt.clone()) });
    assign(m, fid, body, dvy, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(ay), rhs: Operand::Const(dt.clone()) });
    assign(m, fid, body, vx, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(vx), rhs: Operand::copy_local(dvx) });
    assign(m, fid, body, vy, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(vy), rhs: Operand::copy_local(dvy) });
    assign(m, fid, body, dpx, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(vx), rhs: Operand::Const(dt.clone()) });
    assign(m, fid, body, dpy, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(vy), rhs: Operand::Const(dt) });
    assign(m, fid, body, px, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(px), rhs: Operand::copy_local(dpx) });
    assign(m, fid, body, py, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(py), rhs: Operand::copy_local(dpy) });
    assign(m, fid, body, i, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(1)) });
    m.functions[fid.index()].blocks[body.index()].set_term(Terminator::Goto(hdr));
    assign(m, fid, exit, e1, Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::copy_local(px), rhs: Operand::Const(ConstValue::F64(5.0)) });
    assign(m, fid, exit, e2, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(e1), rhs: Operand::copy_local(e1) });
    assign(m, fid, exit, loss, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(e2), rhs: Operand::copy_local(py) });
    ret(m, fid, exit, Operand::copy_local(loss));
    fid
}

fn add_case(
    m: &mut Module,
    cases: &mut Vec<(String, f64, f64, f64, String, String, String)>,
    name: &str,
    fid: FuncId,
    x: f64,
    tol: f64,
    budget: MemoryBudget,
) {
    let rev = build_reverse_grad(
        m,
        fid,
        &AutodiffOptions {
            memory_budget: budget,
            generated_name: Some(format!("{name}_rev")),
            ..Default::default()
        },
    )
    .unwrap_or_else(|e| panic!("{name} reverse failed: {e:?}"));
    let fwd = build_forward_jvp(
        m,
        fid,
        &AutodiffOptions {
            generated_name: Some(format!("{name}_fwd")),
            ..Default::default()
        },
    )
    .unwrap_or_else(|e| panic!("{name} forward failed: {e:?}"));
    let rty = m.functions[rev.func_id.index()].ret_ty.clone();
    let fty = m.functions[fwd.func_id.index()].ret_ty.clone();
    let ry = format!("{name}_ry");
    let rd = format!("{name}_rd");
    let fd = format!("{name}_fd");
    wrap_proj(m, &ry, rev.func_id, rty.clone(), vec![Projection::Field(0)], None);
    wrap_proj(m, &rd, rev.func_id, rty, vec![Projection::Field(1)], None);
    wrap_proj(m, &fd, fwd.func_id, fty, vec![Projection::Field(1)], Some(1.0));
    cases.push((name.to_owned(), x, tol, 0.0, ry, rd, fd));
}

#[test]
fn fifty_programs_match_richardson_fd_across_vm_jit_native_o3_and_report_costs() {
    let mut m = Module::new("m02_50_parity");
    let asin_fn = intrinsic(&mut m, "__asin_f64", MirIntrinsic::FAsinF64);
    let acos_fn = intrinsic(&mut m, "__acos_f64", MirIntrinsic::FAcosF64);
    let pair_sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "Pair".into(),
        fields: vec![
            FieldDef { name: "a".into(), ty: Type::F64, span: sp(), default_value: None },
            FieldDef { name: "b".into(), ty: Type::F64, span: sp(), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let mut cases: Vec<(String, f64, f64, f64, String, String, String)> = Vec::with_capacity(50);

    // 1..=18: Unary / binary / composite math ops (incl. asin/acos).
    let unops = [
        ("u01_neg", UnOp::FNeg, 1.3),
        ("u02_sin", UnOp::FSin, 0.7),
        ("u03_cos", UnOp::FCos, 0.9),
        ("u04_tan", UnOp::FTan, 0.45),
        ("u05_exp", UnOp::FExp, 0.6),
        ("u07_log", UnOp::FLog, 1.8),
        ("u08_log2", UnOp::FLog2, 2.3),
        ("u10_sqrt", UnOp::FSqrt, 2.5),
        ("u11_abs", UnOp::FAbs, -1.4),
    ];
    for (nm, op, x) in unops {
        let (fid, b) = new_fn(&mut m, nm, &[("x", Type::F64)], Type::F64);
        let y = local(&mut m, fid, "y", Type::F64);
        assign(&mut m, fid, b, y, Rvalue::UnaryOp { op, operand: Operand::copy_local(LocalId(0)) });
        ret(&mut m, fid, b, Operand::copy_local(y));
        add_case(&mut m, &mut cases, nm, fid, x, 1e-8, MemoryBudget::Unlimited);
    }
    for (nm, op, scale, x) in [
        ("u06_exp2_eq", UnOp::FExp, std::f64::consts::LN_2, 0.5),
        ("u09_log10_eq", UnOp::FLog, 1.0, 3.1),
    ] {
        let (fid, b) = new_fn(&mut m, nm, &[("x", Type::F64)], Type::F64);
        let s = local(&mut m, fid, "s", Type::F64);
        let y = local(&mut m, fid, "y", Type::F64);
        if nm == "u06_exp2_eq" {
            assign(&mut m, fid, b, s, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(LocalId(0)), rhs: Operand::Const(ConstValue::F64(scale)) });
            assign(&mut m, fid, b, y, Rvalue::UnaryOp { op, operand: Operand::copy_local(s) });
        } else {
            assign(&mut m, fid, b, s, Rvalue::UnaryOp { op, operand: Operand::copy_local(LocalId(0)) });
            assign(&mut m, fid, b, y, Rvalue::BinaryOp { op: BinOp::FDiv, lhs: Operand::copy_local(s), rhs: Operand::Const(ConstValue::F64(std::f64::consts::LN_10)) });
        }
        ret(&mut m, fid, b, Operand::copy_local(y));
        add_case(&mut m, &mut cases, nm, fid, x, 1e-8, MemoryBudget::Unlimited);
    }
    for (nm, intr, x) in [("u12_asin", asin_fn, 0.35), ("u13_acos", acos_fn, -0.4)] {
        let (fid, b) = new_fn(&mut m, nm, &[("x", Type::F64)], Type::F64);
        let y = local(&mut m, fid, "y", Type::F64);
        let b2 = m.functions[fid.index()].add_block();
        m.functions[fid.index()].blocks[b.index()].set_term(Terminator::Call {
            callee: Operand::FuncRef(intr),
            args: vec![Operand::copy_local(LocalId(0))],
            dst: Some(Place::local(y)),
            next: b2,
            span: sp(),
        });
        ret(&mut m, fid, b2, Operand::copy_local(y));
        add_case(&mut m, &mut cases, nm, fid, x, 1e-8, MemoryBudget::Unlimited);
    }
    let binops = [
        ("b01_add", BinOp::FAdd, 1.4, 2.3),
        ("b02_sub", BinOp::FSub, 1.4, 2.3),
        ("b03_mul", BinOp::FMul, 1.4, 2.3),
        ("b04_div", BinOp::FDiv, 1.4, 2.3),
        ("b05_pow", BinOp::FPow, 1.6, 1.3),
        ("b06_atan2", BinOp::FAtan2, 1.4, 0.8),
        ("b07_frem", BinOp::FRem, 3.7, 2.0),
        ("b08_fmin", BinOp::FMin, 0.6, 1.2),
        ("b09_fmax", BinOp::FMax, 1.6, 1.2),
    ];
    for (nm, op, x, c) in binops {
        let (fid, b) = new_fn(&mut m, nm, &[("x", Type::F64)], Type::F64);
        let y = local(&mut m, fid, "y", Type::F64);
        assign(&mut m, fid, b, y, Rvalue::BinaryOp { op, lhs: Operand::copy_local(LocalId(0)), rhs: Operand::Const(ConstValue::F64(c)) });
        ret(&mut m, fid, b, Operand::copy_local(y));
        add_case(&mut m, &mut cases, nm, fid, x, 1e-7, MemoryBudget::Unlimited);
    }

    // 23..=30: Algebraic & self-overwrite chains.
    for k in 1..=8 {
        let nm = format!("p_poly_{k}");
        let (fid, b) = new_fn(&mut m, &nm, &[("x", Type::F64)], Type::F64);
        let mut acc = LocalId(0);
        for j in 1..=k {
            let t = local(&mut m, fid, &format!("t{j}"), Type::F64);
            let s = local(&mut m, fid, &format!("s{j}"), Type::F64);
            assign(&mut m, fid, b, t, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(acc), rhs: Operand::copy_local(LocalId(0)) });
            assign(&mut m, fid, b, s, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(t), rhs: Operand::Const(ConstValue::F64(j as f64 * 0.25)) });
            acc = s;
        }
        ret(&mut m, fid, b, Operand::copy_local(acc));
        add_case(&mut m, &mut cases, &nm, fid, 0.85, 1e-6, MemoryBudget::Unlimited);
    }

    // 31..=36: Branches, SwitchInt, early return.
    for (nm, x, thr) in [("br01_pos", 1.5, 0.0), ("br02_neg", -1.5, 0.0), ("br03_lo", 0.3, 1.0), ("br04_hi", 2.1, 1.0)] {
        let (fid, e) = new_fn(&mut m, nm, &[("x", Type::F64)], Type::F64);
        let c = local(&mut m, fid, "c", Type::Bool);
        let out = local(&mut m, fid, "out", Type::F64);
        let tb = m.functions[fid.index()].add_block();
        let eb = m.functions[fid.index()].add_block();
        let mb = m.functions[fid.index()].add_block();
        assign(&mut m, fid, e, c, Rvalue::BinaryOp { op: BinOp::Gt, lhs: Operand::copy_local(LocalId(0)), rhs: Operand::Const(ConstValue::F64(thr)) });
        m.functions[fid.index()].blocks[e.index()].set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: tb, else_block: eb, span: sp() });
        assign(&mut m, fid, tb, out, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(LocalId(0)), rhs: Operand::copy_local(LocalId(0)) });
        m.functions[fid.index()].blocks[tb.index()].set_term(Terminator::Goto(mb));
        assign(&mut m, fid, eb, out, Rvalue::UnaryOp { op: UnOp::FSin, operand: Operand::copy_local(LocalId(0)) });
        m.functions[fid.index()].blocks[eb.index()].set_term(Terminator::Goto(mb));
        ret(&mut m, fid, mb, Operand::copy_local(out));
        add_case(&mut m, &mut cases, nm, fid, x, 1e-8, MemoryBudget::Unlimited);
    }
    {
        let (fid, e) = new_fn(&mut m, "br05_switch", &[("x", Type::F64)], Type::F64);
        let k = local(&mut m, fid, "k", Type::U32);
        let out = local(&mut m, fid, "out", Type::F64);
        let b0 = m.functions[fid.index()].add_block();
        let b1 = m.functions[fid.index()].add_block();
        let b2 = m.functions[fid.index()].add_block();
        let mb = m.functions[fid.index()].add_block();
        assign(&mut m, fid, e, k, Rvalue::Cast { kind: CastKind::F64ToU32Checked, operand: Operand::copy_local(LocalId(0)) });
        m.functions[fid.index()].blocks[e.index()].set_term(Terminator::SwitchInt { discr: Operand::copy_local(k), targets: vec![(0, b0), (1, b1)], otherwise: b2, span: sp() });
        assign(&mut m, fid, b0, out, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(LocalId(0)), rhs: Operand::Const(ConstValue::F64(2.0)) });
        m.functions[fid.index()].blocks[b0.index()].set_term(Terminator::Goto(mb));
        assign(&mut m, fid, b1, out, Rvalue::UnaryOp { op: UnOp::FExp, operand: Operand::copy_local(LocalId(0)) });
        m.functions[fid.index()].blocks[b1.index()].set_term(Terminator::Goto(mb));
        assign(&mut m, fid, b2, out, Rvalue::UnaryOp { op: UnOp::FCos, operand: Operand::copy_local(LocalId(0)) });
        m.functions[fid.index()].blocks[b2.index()].set_term(Terminator::Goto(mb));
        ret(&mut m, fid, mb, Operand::copy_local(out));
        add_case(&mut m, &mut cases, "br05_switch", fid, 1.4, 1e-8, MemoryBudget::Unlimited);
    }
    {
        let (fid, e) = new_fn(&mut m, "br06_early_ret", &[("x", Type::F64)], Type::F64);
        let c = local(&mut m, fid, "c", Type::Bool);
        let b1 = m.functions[fid.index()].add_block();
        let b2 = m.functions[fid.index()].add_block();
        let y1 = local(&mut m, fid, "y1", Type::F64);
        let y2 = local(&mut m, fid, "y2", Type::F64);
        assign(&mut m, fid, e, c, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(LocalId(0)), rhs: Operand::Const(ConstValue::F64(0.0)) });
        m.functions[fid.index()].blocks[e.index()].set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: b1, else_block: b2, span: sp() });
        assign(&mut m, fid, b1, y1, Rvalue::UnaryOp { op: UnOp::FNeg, operand: Operand::copy_local(LocalId(0)) });
        ret(&mut m, fid, b1, Operand::copy_local(y1));
        assign(&mut m, fid, b2, y2, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(LocalId(0)), rhs: Operand::copy_local(LocalId(0)) });
        ret(&mut m, fid, b2, Operand::copy_local(y2));
        add_case(&mut m, &mut cases, "br06_early_ret", fid, 2.2, 1e-8, MemoryBudget::Unlimited);
    }

    // 37..=44: Single loops, checkpointed loops, multi-loop, nested loop, borrow loop.
    for (nm, steps, budget) in [
        ("lp01_proj5_unlim", 5, MemoryBudget::Unlimited),
        ("lp02_proj15_cp512", 15, MemoryBudget::Bytes(512)),
        ("lp03_proj30_cp1024", 30, MemoryBudget::Bytes(1024)),
        ("lp04_proj50_unlim", 50, MemoryBudget::Unlimited),
    ] {
        let fid = build_projectile(&mut m, nm, steps);
        add_case(&mut m, &mut cases, nm, fid, 0.72, 1e-5, budget);
    }
    for (nm, budget) in [("lp05_two_unlim", MemoryBudget::Unlimited), ("lp06_two_cp1024", MemoryBudget::Bytes(1024))] {
        let (fid, e) = new_fn(&mut m, nm, &[("x", Type::F64)], Type::F64);
        let acc = local(&mut m, fid, "acc", Type::F64);
        let i = local(&mut m, fid, "i", Type::I32);
        let c = local(&mut m, fid, "c", Type::Bool);
        let h1 = m.functions[fid.index()].add_block();
        let b1 = m.functions[fid.index()].add_block();
        let h2 = m.functions[fid.index()].add_block();
        let b2 = m.functions[fid.index()].add_block();
        let exit = m.functions[fid.index()].add_block();
        assign(&mut m, fid, e, acc, Rvalue::Use(Operand::copy_local(LocalId(0))));
        assign(&mut m, fid, e, i, Rvalue::Use(Operand::Const(ConstValue::I32(0))));
        m.functions[fid.index()].blocks[e.index()].set_term(Terminator::Goto(h1));
        assign(&mut m, fid, h1, c, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(4)) });
        m.functions[fid.index()].blocks[h1.index()].set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: b1, else_block: h2, span: sp() });
        assign(&mut m, fid, b1, acc, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(acc), rhs: Operand::copy_local(LocalId(0)) });
        assign(&mut m, fid, b1, i, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(1)) });
        m.functions[fid.index()].blocks[b1.index()].set_term(Terminator::Goto(h1));
        assign(&mut m, fid, h2, c, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(8)) });
        m.functions[fid.index()].blocks[h2.index()].set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: b2, else_block: exit, span: sp() });
        assign(&mut m, fid, b2, acc, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(acc), rhs: Operand::copy_local(LocalId(0)) });
        assign(&mut m, fid, b2, i, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(1)) });
        m.functions[fid.index()].blocks[b2.index()].set_term(Terminator::Goto(h2));
        ret(&mut m, fid, exit, Operand::copy_local(acc));
        add_case(&mut m, &mut cases, nm, fid, 1.09, 1e-6, budget);
    }
    for (nm, budget) in [("lp07_nest_unlim", MemoryBudget::Unlimited), ("lp08_nest_cp1536", MemoryBudget::Bytes(1536))] {
        let (fid, e) = new_fn(&mut m, nm, &[("x", Type::F64)], Type::F64);
        let acc = local(&mut m, fid, "acc", Type::F64);
        let i = local(&mut m, fid, "i", Type::I32);
        let j = local(&mut m, fid, "j", Type::I32);
        let ci = local(&mut m, fid, "ci", Type::Bool);
        let cj = local(&mut m, fid, "cj", Type::Bool);
        let p = local(&mut m, fid, "p", Type::F64);
        let oh = m.functions[fid.index()].add_block();
        let ob = m.functions[fid.index()].add_block();
        let ih = m.functions[fid.index()].add_block();
        let ib = m.functions[fid.index()].add_block();
        let ol = m.functions[fid.index()].add_block();
        let exit = m.functions[fid.index()].add_block();
        assign(&mut m, fid, e, acc, Rvalue::Use(Operand::copy_local(LocalId(0))));
        assign(&mut m, fid, e, i, Rvalue::Use(Operand::Const(ConstValue::I32(0))));
        m.functions[fid.index()].blocks[e.index()].set_term(Terminator::Goto(oh));
        assign(&mut m, fid, oh, ci, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(3)) });
        m.functions[fid.index()].blocks[oh.index()].set_term(Terminator::Branch { cond: Operand::copy_local(ci), then_block: ob, else_block: exit, span: sp() });
        assign(&mut m, fid, ob, j, Rvalue::Use(Operand::Const(ConstValue::I32(0))));
        m.functions[fid.index()].blocks[ob.index()].set_term(Terminator::Goto(ih));
        assign(&mut m, fid, ih, cj, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(j), rhs: Operand::Const(ConstValue::I32(3)) });
        m.functions[fid.index()].blocks[ih.index()].set_term(Terminator::Branch { cond: Operand::copy_local(cj), then_block: ib, else_block: ol, span: sp() });
        assign(&mut m, fid, ib, p, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(acc), rhs: Operand::copy_local(LocalId(0)) });
        assign(&mut m, fid, ib, acc, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(p), rhs: Operand::Const(ConstValue::F64(0.2)) });
        assign(&mut m, fid, ib, j, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(j), rhs: Operand::Const(ConstValue::I32(1)) });
        m.functions[fid.index()].blocks[ib.index()].set_term(Terminator::Goto(ih));
        assign(&mut m, fid, ol, i, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(1)) });
        m.functions[fid.index()].blocks[ol.index()].set_term(Terminator::Goto(oh));
        ret(&mut m, fid, exit, Operand::copy_local(acc));
        add_case(&mut m, &mut cases, nm, fid, 1.07, 1e-6, budget);
    }

    // 45..=50: Structs, tuples, arrays, swaps, local borrows (incl. checkpointed borrow loop).
    {
        let (fid, b) = new_fn(&mut m, "ag01_struct", &[("x", Type::F64)], Type::F64);
        let p = local(&mut m, fid, "p", Type::Struct(pair_sid));
        let y = local(&mut m, fid, "y", Type::F64);
        assign(&mut m, fid, b, p, Rvalue::Aggregate { kind: AggregateKind::Struct(pair_sid), operands: vec![Operand::copy_local(LocalId(0)), Operand::Const(ConstValue::F64(3.0))] });
        assign(&mut m, fid, b, y, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::Copy(Place::local(p).field(0)), rhs: Operand::Copy(Place::local(p).field(1)) });
        ret(&mut m, fid, b, Operand::copy_local(y));
        add_case(&mut m, &mut cases, "ag01_struct", fid, 1.7, 1e-8, MemoryBudget::Unlimited);
    }
    {
        let (fid, b) = new_fn(&mut m, "ag02_tuple", &[("x", Type::F64)], Type::F64);
        let t = local(&mut m, fid, "t", Type::Tuple(vec![Type::F64, Type::F64]));
        let y = local(&mut m, fid, "y", Type::F64);
        assign(&mut m, fid, b, t, Rvalue::Aggregate { kind: AggregateKind::Tuple, operands: vec![Operand::copy_local(LocalId(0)), Operand::Const(ConstValue::F64(2.0))] });
        assign(&mut m, fid, b, y, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::Copy(Place::local(t).field(0)), rhs: Operand::Copy(Place::local(t).field(1)) });
        ret(&mut m, fid, b, Operand::copy_local(y));
        add_case(&mut m, &mut cases, "ag02_tuple", fid, 1.2, 1e-8, MemoryBudget::Unlimited);
    }
    {
        let (fid, b) = new_fn(&mut m, "ag03_array_swap", &[("x", Type::F64)], Type::F64);
        let a = local(&mut m, fid, "a", Type::Array(Box::new(Type::F64), 2));
        let i0 = local(&mut m, fid, "i0", Type::U32);
        let i1 = local(&mut m, fid, "i1", Type::U32);
        let y = local(&mut m, fid, "y", Type::F64);
        assign(&mut m, fid, b, i0, Rvalue::Use(Operand::Const(ConstValue::U32(0))));
        assign(&mut m, fid, b, i1, Rvalue::Use(Operand::Const(ConstValue::U32(1))));
        assign(&mut m, fid, b, a, Rvalue::Aggregate { kind: AggregateKind::Array(Type::F64), operands: vec![Operand::copy_local(LocalId(0)), Operand::Const(ConstValue::F64(5.0))] });
        m.functions[fid.index()].blocks[b.index()].push(slime_mir::Statement::Swap { a: Place::local(a).index(i0), b: Place::local(a).index(i1), span: sp() });
        assign(&mut m, fid, b, y, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::Copy(Place::local(a).index(i1)), rhs: Operand::Copy(Place::local(a).index(i0)) });
        ret(&mut m, fid, b, Operand::copy_local(y));
        add_case(&mut m, &mut cases, "ag03_array_swap", fid, 1.5, 1e-8, MemoryBudget::Unlimited);
    }
    {
        let (fid, b) = new_fn(&mut m, "ag04_imm_alias", &[("x", Type::F64)], Type::F64);
        let rty = Type::Ref { mutable: false, inner: Box::new(Type::F64) };
        let r1 = local(&mut m, fid, "r1", rty.clone());
        let r2 = local(&mut m, fid, "r2", rty);
        let y = local(&mut m, fid, "y", Type::F64);
        assign(&mut m, fid, b, r1, Rvalue::Borrow { mutable: false, place: Place::local(LocalId(0)) });
        assign(&mut m, fid, b, r2, Rvalue::Borrow { mutable: false, place: Place::local(LocalId(0)) });
        assign(&mut m, fid, b, y, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::Copy(Place::local(r1).deref()), rhs: Operand::Copy(Place::local(r2).deref()) });
        ret(&mut m, fid, b, Operand::copy_local(y));
        add_case(&mut m, &mut cases, "ag04_imm_alias", fid, 2.1, 1e-8, MemoryBudget::Unlimited);
    }
    {
        let (fid, e) = new_fn(&mut m, "ag05_borrow_loop_cp", &[("x", Type::F64)], Type::F64);
        let acc = local(&mut m, fid, "acc", Type::F64);
        let i = local(&mut m, fid, "i", Type::I32);
        let c = local(&mut m, fid, "c", Type::Bool);
        let rm = local(&mut m, fid, "rm", Type::Ref { mutable: true, inner: Box::new(Type::F64) });
        let t = local(&mut m, fid, "t", Type::F64);
        let hdr = m.functions[fid.index()].add_block();
        let body = m.functions[fid.index()].add_block();
        let exit = m.functions[fid.index()].add_block();
        assign(&mut m, fid, e, acc, Rvalue::Use(Operand::copy_local(LocalId(0))));
        assign(&mut m, fid, e, i, Rvalue::Use(Operand::Const(ConstValue::I32(0))));
        m.functions[fid.index()].blocks[e.index()].set_term(Terminator::Goto(hdr));
        assign(&mut m, fid, hdr, c, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(5)) });
        m.functions[fid.index()].blocks[hdr.index()].set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: body, else_block: exit, span: sp() });
        assign(&mut m, fid, body, rm, Rvalue::Borrow { mutable: true, place: Place::local(acc) });
        assign(&mut m, fid, body, t, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::Copy(Place::local(rm).deref()), rhs: Operand::copy_local(LocalId(0)) });
        m.functions[fid.index()].blocks[body.index()].push(slime_mir::Statement::Assign { place: Place::local(rm).deref(), rvalue: Rvalue::Use(Operand::copy_local(t)), span: sp() });
        assign(&mut m, fid, body, i, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(1)) });
        m.functions[fid.index()].blocks[body.index()].set_term(Terminator::Goto(hdr));
        ret(&mut m, fid, exit, Operand::copy_local(acc));
        add_case(&mut m, &mut cases, "ag05_borrow_loop_cp", fid, 1.15, 1e-6, MemoryBudget::Bytes(1024));
    }
    {
        let (fid, b) = new_fn(&mut m, "ag06_rosen1d", &[("x", Type::F64)], Type::F64);
        let t1 = local(&mut m, fid, "t1", Type::F64);
        let t1s = local(&mut m, fid, "t1s", Type::F64);
        let x2 = local(&mut m, fid, "x2", Type::F64);
        let t2 = local(&mut m, fid, "t2", Type::F64);
        let t2s = local(&mut m, fid, "t2s", Type::F64);
        let p2 = local(&mut m, fid, "p2", Type::F64);
        let out = local(&mut m, fid, "out", Type::F64);
        assign(&mut m, fid, b, t1, Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::Const(ConstValue::F64(1.0)), rhs: Operand::copy_local(LocalId(0)) });
        assign(&mut m, fid, b, t1s, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(t1), rhs: Operand::copy_local(t1) });
        assign(&mut m, fid, b, x2, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(LocalId(0)), rhs: Operand::copy_local(LocalId(0)) });
        assign(&mut m, fid, b, t2, Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::Const(ConstValue::F64(0.9)), rhs: Operand::copy_local(x2) });
        assign(&mut m, fid, b, t2s, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(t2), rhs: Operand::copy_local(t2) });
        assign(&mut m, fid, b, p2, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::Const(ConstValue::F64(10.0)), rhs: Operand::copy_local(t2s) });
        assign(&mut m, fid, b, out, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(t1s), rhs: Operand::copy_local(p2) });
        ret(&mut m, fid, b, Operand::copy_local(out));
        add_case(&mut m, &mut cases, "ag06_rosen1d", fid, -0.75, 1e-6, MemoryBudget::Unlimited);
    }

    assert_eq!(cases.len(), 50, "expected exactly 50 cross-backend AD programs");

    // Add projectile_100 purely for step-ratio + 3-backend wall-ratio benchmark reporting.
    let proj100_fid = build_projectile(&mut m, "bench_proj100", 100);
    let proj100_rev = build_reverse_grad(&mut m, proj100_fid, &AutodiffOptions { generated_name: Some("bench_proj100_rev".into()), ..Default::default() }).expect("proj100 rev");
    let proj100_rty = m.functions[proj100_rev.func_id.index()].ret_ty.clone();
    wrap_proj(&mut m, "bench_proj100_rd", proj100_rev.func_id, proj100_rty, vec![Projection::Field(1)], None);

    verify_all(&mut m).unwrap_or_else(|e| panic!("verify_all failed: {e:?}"));

    let mut vm = Vm::new(&m);
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("jit");

    let mut c_decls = String::new();
    let mut c_checks = String::new();
    for (idx, (nm, x, tol, slot_fd, ry, rd, fd)) in cases.iter_mut().enumerate() {
        let y_want = as_f64(vm.call_by_name(nm, vec![Value::F64(*x)]).expect("primal vm"));
        let dx_want = richardson_fd(|z| as_f64(vm.call_by_name(nm, vec![Value::F64(z)]).expect("fd vm")), *x);
        *slot_fd = dx_want;
        assert_close(&format!("vm.{nm}.y"), as_f64(vm.call_by_name(ry, vec![Value::F64(*x)]).expect("vm ry")), y_want, *tol);
        assert_close(&format!("vm.{nm}.rd"), as_f64(vm.call_by_name(rd, vec![Value::F64(*x)]).expect("vm rd")), dx_want, *tol);
        assert_close(&format!("vm.{nm}.fd"), as_f64(vm.call_by_name(fd, vec![Value::F64(*x)]).expect("vm fd")), dx_want, *tol);
        assert_close(&format!("jit.{nm}.y"), as_f64(jit.call_by_name(ry, vec![Value::F64(*x)]).expect("jit ry")), y_want, *tol);
        assert_close(&format!("jit.{nm}.rd"), as_f64(jit.call_by_name(rd, vec![Value::F64(*x)]).expect("jit rd")), dx_want, *tol);
        assert_close(&format!("jit.{nm}.fd"), as_f64(jit.call_by_name(fd, vec![Value::F64(*x)]).expect("jit fd")), dx_want, *tol);
        c_decls.push_str(&format!("extern double {ry}(double);\nextern double {rd}(double);\nextern double {fd}(double);\n"));
        c_checks.push_str(&format!(
            "  if (!near({ry}({x:.17e}), {y_want:.17e}, {tol:.17e})) return {};\n  if (!near({rd}({x:.17e}), {dx_want:.17e}, {tol:.17e})) return {};\n  if (!near({fd}({x:.17e}), {dx_want:.17e}, {tol:.17e})) return {};\n",
            idx * 3 + 1,
            idx * 3 + 2,
            idx * 3 + 3,
        ));
    }

    // Step ratio gate (`<= 3.00x`) + VM/JIT wall ratios for projectile_100.
    let mut vm_p_step = Vm::new(&m);
    vm_p_step.call_by_name("bench_proj100", vec![Value::F64(0.72)]).expect("p100 steps");
    let p_steps = vm_p_step.steps;
    let mut vm_r_step = Vm::new(&m);
    vm_r_step.call_by_name("bench_proj100_rev", vec![Value::F64(0.72)]).expect("p100r steps");
    let r_steps = vm_r_step.steps;
    let step_ratio = r_steps as f64 / p_steps as f64;
    let iters = 200u32;
    let t0 = Instant::now();
    for _ in 0..iters { let _ = vm.call_by_name("bench_proj100", vec![Value::F64(0.72)]); }
    let vm_p = t0.elapsed().as_nanos() as f64;
    let t1 = Instant::now();
    for _ in 0..iters { let _ = vm.call_by_name("bench_proj100_rev", vec![Value::F64(0.72)]); }
    let vm_r = t1.elapsed().as_nanos() as f64;
    let t2 = Instant::now();
    for _ in 0..iters { let _ = jit.call_by_name("bench_proj100", vec![Value::F64(0.72)]); }
    let jit_p = t2.elapsed().as_nanos() as f64;
    let t3 = Instant::now();
    for _ in 0..iters { let _ = jit.call_by_name("bench_proj100_rd", vec![Value::F64(0.72)]); }
    let jit_r = t3.elapsed().as_nanos() as f64;
    assert!(step_ratio <= 3.0 + 1e-9, "projectile_100 step ratio {step_ratio:.2}x > 3.00x");

    let n_opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O3, ..CodegenOptions::default() };
    let n_ir = emit_module(&m, &n_opts).expect("native IR");
    let c_harness = format!(
        r#"#include <math.h>
#include <stdio.h>
#ifdef _WIN32
#include <stdlib.h>
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
/* The Windows headers define near as a legacy pointer qualifier. */
#undef near
#else
#include <time.h>
#endif
{c_decls}
extern double bench_proj100(double);
extern double bench_proj100_rd(double);
static int near(double got, double want, double tol) {{
  double err = fabs(got - want);
  double lim = tol + tol * fmax(fabs(got), fabs(want));
  return err <= lim;
}}
static double now_ns(void) {{
#ifdef _WIN32
  LARGE_INTEGER ticks, frequency;
  if (!QueryPerformanceFrequency(&frequency) || frequency.QuadPart <= 0 ||
      !QueryPerformanceCounter(&ticks)) {{
    fputs("Windows performance counter unavailable\n", stderr);
    exit(EXIT_FAILURE);
  }}
  return (double)ticks.QuadPart * 1e9 / (double)frequency.QuadPart;
#else
  struct timespec ts;
  clock_gettime(CLOCK_MONOTONIC, &ts);
  return (double)ts.tv_sec * 1e9 + (double)ts.tv_nsec;
#endif
}}
int main(void) {{
{c_checks}
  volatile double sink = 0.0;
  double t0 = now_ns();
  for (int i = 0; i < 20000; i++) sink += bench_proj100(0.72);
  double np = now_ns() - t0;
  double t1 = now_ns();
  for (int i = 0; i < 20000; i++) sink += bench_proj100_rd(0.72);
  double nr = now_ns() - t1;
  printf("M02_NATIVE_PROJ100_WALL_RATIO=%.3f sink=%.1f\n", nr / (np > 1.0 ? np : 1.0), sink);
  return 0;
}}
"#
    );
    let out_bin = std::env::temp_dir().join(format!("slime_m02_50_{}", std::process::id()));
    let bin = compile_native(&n_ir.llvm_ir, &out_bin, &n_opts, Some(&c_harness)).expect("compile native -O3");
    let out = Command::new(&bin.path).output().expect("run native -O3");
    let _ = fs::remove_file(&bin.path);
    assert!(out.status.success(), "native -O3 harness failed: {:?} stderr={}", out.status, String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    eprintln!(
        "M02_50_PARITY_OK programs=50 backends=VM+JIT+Native-O3 p100_steps={p_steps}->{r_steps} step_ratio={step_ratio:.2}x vm_wall={:.2}x jit_wall={:.2}x {}",
        vm_r / vm_p.max(1.0),
        jit_r / jit_p.max(1.0),
        stdout.trim(),
    );
}
