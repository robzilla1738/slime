//! Multi-backend (VM + Cranelift JIT + Native -O3) regressions for M02 reverse-mode AD:
//! - Simultaneously live immutable aliases of the same local (`r1 = &x; r2 = &x; t = *r1 + *r2; y = asin(*r1)`).
//! - Reassigned mutable borrow local (`r = &mut x; t = *r * 3.0; r = &mut w; y = asin(*r)`).
//! - Mutable borrow immutably reborrowed, then reassigned (`r1 = &mut x; r2 = &*r1; t = *r2 * 4.0; r1 = &mut w; y = asin(*r1)`).
#![allow(missing_docs)]

use std::fs;
use std::process::Command;

use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{compile_native, emit_module, CodegenOptions, OptLevel, Target};
use slime_mir::autodiff::{build_reverse_grad, AutodiffOptions};
use slime_mir::{
    verify_all, BinOp, BlockId, ConstValue, FuncId, Function, LocalId, MirIntrinsic, Module,
    Operand, Place, Rvalue, Span, Statement, Terminator, Type,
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

fn add_asin_stub(module: &mut Module) -> FuncId {
    let mut f = Function::new("__asin_f64", Type::F64, sp());
    f.add_param("x", Type::F64, false, sp());
    f.intrinsic = Some(MirIntrinsic::FAsinF64);
    let b = f.add_block();
    f.blocks[b.index()].set_term(Terminator::Unreachable { span: sp() });
    module.add_function(f)
}

fn push_assign(m: &mut Module, fid: FuncId, b: BlockId, dst: LocalId, rv: Rvalue) {
    m.functions[fid.index()].blocks[b.index()].push(Statement::Assign {
        place: Place::local(dst),
        rvalue: rv,
        span: sp(),
    });
}

fn local(m: &mut Module, fid: FuncId, name: &str, ty: Type) -> LocalId {
    m.functions[fid.index()].add_local(name, ty, true, sp())
}

fn set_ret(m: &mut Module, fid: FuncId, b: BlockId, op: Operand) {
    m.functions[fid.index()].blocks[b.index()].set_term(Terminator::Return { value: op, span: sp() });
}

fn add_proj_wrapper(
    m: &mut Module,
    name: &str,
    callee: FuncId,
    params: &[(&str, Type)],
    res_ty: Type,
    projs: Vec<slime_mir::Projection>,
) {
    let (wid, b) = new_fn(m, name, params, Type::F64);
    let res = local(m, wid, "res", res_ty);
    let out = local(m, wid, "out", Type::F64);
    let b2 = m.functions[wid.index()].add_block();
    let args = (0..params.len()).map(|i| Operand::copy_local(LocalId(i as u32))).collect();
    m.functions[wid.index()].blocks[b.index()].set_term(Terminator::Call {
        callee: Operand::FuncRef(callee),
        args,
        dst: Some(Place::local(res)),
        next: b2,
        span: sp(),
    });
    push_assign(m, wid, b2, out, Rvalue::Use(Operand::Copy(Place { local: res, projections: projs })));
    set_ret(m, wid, b2, Operand::copy_local(out));
}

fn as_f64(v: Value) -> f64 {
    match v {
        Value::F64(x) => x,
        other => panic!("expected f64, got {other:?}"),
    }
}

fn richardson_fd(mut f: impl FnMut(f64) -> f64, x: f64) -> f64 {
    let h = 1.0e-4 * x.abs().max(1.0);
    let d_h = (f(x + h) - f(x - h)) / (2.0 * h);
    let h2 = h * 0.5;
    let d_h2 = (f(x + h2) - f(x - h2)) / (2.0 * h2);
    (4.0 * d_h2 - d_h) / 3.0
}

fn assert_close(label: &str, got: f64, want: f64) {
    let err = (got - want).abs();
    let lim = 1e-9 + 1e-9 * want.abs().max(got.abs());
    assert!(err <= lim, "{label}: got={got:.15e}, want={want:.15e}, err={err:.3e} > {lim:.3e}");
}

#[test]
fn m02_overlapping_imm_aliases_and_reassigned_borrows_match_across_vm_jit_native_o3() {
    let mut m = Module::new("m02_alias_adj");
    let asin = add_asin_stub(&mut m);

    // 1. `r1 = &x; r2 = &x; t = *r1 + *r2; y = asin(*r1); ret t + y`
    let (imm_ov, b) = new_fn(&mut m, "imm_ov", &[("x", Type::F64)], Type::F64);
    let rty = Type::Ref { mutable: false, inner: Box::new(Type::F64) };
    let r1 = local(&mut m, imm_ov, "r1", rty.clone());
    let r2 = local(&mut m, imm_ov, "r2", rty);
    let t = local(&mut m, imm_ov, "t", Type::F64);
    let y = local(&mut m, imm_ov, "y", Type::F64);
    let out = local(&mut m, imm_ov, "out", Type::F64);
    let b2 = m.functions[imm_ov.index()].add_block();
    push_assign(&mut m, imm_ov, b, r1, Rvalue::Borrow { mutable: false, place: Place::local(LocalId(0)) });
    push_assign(&mut m, imm_ov, b, r2, Rvalue::Borrow { mutable: false, place: Place::local(LocalId(0)) });
    push_assign(&mut m, imm_ov, b, t, Rvalue::BinaryOp {
        op: BinOp::FAdd,
        lhs: Operand::Copy(Place::local(r1).deref()),
        rhs: Operand::Copy(Place::local(r2).deref()),
    });
    m.functions[imm_ov.index()].blocks[b.index()].set_term(Terminator::Call {
        callee: Operand::FuncRef(asin),
        args: vec![Operand::Copy(Place::local(r1).deref())],
        dst: Some(Place::local(y)),
        next: b2,
        span: sp(),
    });
    push_assign(&mut m, imm_ov, b2, out, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(t), rhs: Operand::copy_local(y) });
    set_ret(&mut m, imm_ov, b2, Operand::copy_local(out));

    // 2. `r = &mut x; t = *r * 3.0; r = &mut w; y = asin(*r); ret t + y`
    let (rb, b) = new_fn(&mut m, "rb", &[("x", Type::F64), ("w", Type::F64)], Type::F64);
    let mrty = Type::Ref { mutable: true, inner: Box::new(Type::F64) };
    let r = local(&mut m, rb, "r", mrty.clone());
    let t = local(&mut m, rb, "t", Type::F64);
    let y = local(&mut m, rb, "y", Type::F64);
    let out = local(&mut m, rb, "out", Type::F64);
    let b2 = m.functions[rb.index()].add_block();
    push_assign(&mut m, rb, b, r, Rvalue::Borrow { mutable: true, place: Place::local(LocalId(0)) });
    push_assign(&mut m, rb, b, t, Rvalue::BinaryOp {
        op: BinOp::FMul,
        lhs: Operand::Copy(Place::local(r).deref()),
        rhs: Operand::Const(ConstValue::F64(3.0)),
    });
    push_assign(&mut m, rb, b, r, Rvalue::Borrow { mutable: true, place: Place::local(LocalId(1)) });
    m.functions[rb.index()].blocks[b.index()].set_term(Terminator::Call {
        callee: Operand::FuncRef(asin),
        args: vec![Operand::Copy(Place::local(r).deref())],
        dst: Some(Place::local(y)),
        next: b2,
        span: sp(),
    });
    push_assign(&mut m, rb, b2, out, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(t), rhs: Operand::copy_local(y) });
    set_ret(&mut m, rb, b2, Operand::copy_local(out));

    // 3. `r1 = &mut x; r2 = &*r1; t = *r2 * 4.0; r1 = &mut w; y = asin(*r1); ret t + y`
    let (mir_f, b) = new_fn(&mut m, "mir_rb", &[("x", Type::F64), ("w", Type::F64)], Type::F64);
    let r1 = local(&mut m, mir_f, "r1", mrty);
    let r2 = local(&mut m, mir_f, "r2", Type::Ref { mutable: false, inner: Box::new(Type::F64) });
    let t = local(&mut m, mir_f, "t", Type::F64);
    let y = local(&mut m, mir_f, "y", Type::F64);
    let out = local(&mut m, mir_f, "out", Type::F64);
    let b2 = m.functions[mir_f.index()].add_block();
    push_assign(&mut m, mir_f, b, r1, Rvalue::Borrow { mutable: true, place: Place::local(LocalId(0)) });
    push_assign(&mut m, mir_f, b, r2, Rvalue::Borrow { mutable: false, place: Place::local(r1).deref() });
    push_assign(&mut m, mir_f, b, t, Rvalue::BinaryOp {
        op: BinOp::FMul,
        lhs: Operand::Copy(Place::local(r2).deref()),
        rhs: Operand::Const(ConstValue::F64(4.0)),
    });
    push_assign(&mut m, mir_f, b, r1, Rvalue::Borrow { mutable: true, place: Place::local(LocalId(1)) });
    m.functions[mir_f.index()].blocks[b.index()].set_term(Terminator::Call {
        callee: Operand::FuncRef(asin),
        args: vec![Operand::Copy(Place::local(r1).deref())],
        dst: Some(Place::local(y)),
        next: b2,
        span: sp(),
    });
    push_assign(&mut m, mir_f, b2, out, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(t), rhs: Operand::copy_local(y) });
    set_ret(&mut m, mir_f, b2, Operand::copy_local(out));

    let imm_rev = build_reverse_grad(&mut m, imm_ov, &AutodiffOptions::default()).expect("imm_ov rev");
    let rb_rev = build_reverse_grad(&mut m, rb, &AutodiffOptions::default()).expect("rb rev");
    let mir_rev = build_reverse_grad(&mut m, mir_f, &AutodiffOptions::default()).expect("mir_rb rev");

    let t1 = m.functions[imm_rev.func_id.index()].ret_ty.clone();
    let t2 = m.functions[rb_rev.func_id.index()].ret_ty.clone();
    let t3 = m.functions[mir_rev.func_id.index()].ret_ty.clone();
    add_proj_wrapper(&mut m, "imm_ov_y", imm_rev.func_id, &[("x", Type::F64)], t1.clone(), vec![slime_mir::Projection::Field(0)]);
    add_proj_wrapper(&mut m, "imm_ov_dx", imm_rev.func_id, &[("x", Type::F64)], t1, vec![slime_mir::Projection::Field(1)]);
    add_proj_wrapper(&mut m, "rb_y", rb_rev.func_id, &[("x", Type::F64), ("w", Type::F64)], t2.clone(), vec![slime_mir::Projection::Field(0)]);
    add_proj_wrapper(&mut m, "rb_dx", rb_rev.func_id, &[("x", Type::F64), ("w", Type::F64)], t2.clone(), vec![slime_mir::Projection::Field(1), slime_mir::Projection::Field(0)]);
    add_proj_wrapper(&mut m, "rb_dw", rb_rev.func_id, &[("x", Type::F64), ("w", Type::F64)], t2, vec![slime_mir::Projection::Field(1), slime_mir::Projection::Field(1)]);
    add_proj_wrapper(&mut m, "mir_y", mir_rev.func_id, &[("x", Type::F64), ("w", Type::F64)], t3.clone(), vec![slime_mir::Projection::Field(0)]);
    add_proj_wrapper(&mut m, "mir_dx", mir_rev.func_id, &[("x", Type::F64), ("w", Type::F64)], t3.clone(), vec![slime_mir::Projection::Field(1), slime_mir::Projection::Field(0)]);
    add_proj_wrapper(&mut m, "mir_dw", mir_rev.func_id, &[("x", Type::F64), ("w", Type::F64)], t3, vec![slime_mir::Projection::Field(1), slime_mir::Projection::Field(1)]);

    verify_all(&mut m).unwrap_or_else(|e| panic!("verify_all failed: {e:?}"));

    let mut vm = Vm::new(&m);
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("jit init");

    let x_imm = 0.35;
    let imm_y_want = as_f64(vm.call_by_name("imm_ov", vec![Value::F64(x_imm)]).expect("primal imm_ov"));
    let imm_dx_want = richardson_fd(|z| as_f64(vm.call_by_name("imm_ov", vec![Value::F64(z)]).expect("fd")), x_imm);

    let (x_rb, w_rb) = (0.7, 0.4);
    let rb_y_want = as_f64(vm.call_by_name("rb", vec![Value::F64(x_rb), Value::F64(w_rb)]).expect("primal rb"));
    let rb_dx_want = richardson_fd(|z| as_f64(vm.call_by_name("rb", vec![Value::F64(z), Value::F64(w_rb)]).expect("fd")), x_rb);
    let rb_dw_want = richardson_fd(|z| as_f64(vm.call_by_name("rb", vec![Value::F64(x_rb), Value::F64(z)]).expect("fd")), w_rb);

    let (x_mir, w_mir) = (0.5, 0.25);
    let mir_y_want = as_f64(vm.call_by_name("mir_rb", vec![Value::F64(x_mir), Value::F64(w_mir)]).expect("primal mir_rb"));
    let mir_dx_want = richardson_fd(|z| as_f64(vm.call_by_name("mir_rb", vec![Value::F64(z), Value::F64(w_mir)]).expect("fd")), x_mir);
    let mir_dw_want = richardson_fd(|z| as_f64(vm.call_by_name("mir_rb", vec![Value::F64(x_mir), Value::F64(z)]).expect("fd")), w_mir);

    let checks = [
        ("imm_ov_y", vec![Value::F64(x_imm)], imm_y_want),
        ("imm_ov_dx", vec![Value::F64(x_imm)], imm_dx_want),
        ("rb_y", vec![Value::F64(x_rb), Value::F64(w_rb)], rb_y_want),
        ("rb_dx", vec![Value::F64(x_rb), Value::F64(w_rb)], rb_dx_want),
        ("rb_dw", vec![Value::F64(x_rb), Value::F64(w_rb)], rb_dw_want),
        ("mir_y", vec![Value::F64(x_mir), Value::F64(w_mir)], mir_y_want),
        ("mir_dx", vec![Value::F64(x_mir), Value::F64(w_mir)], mir_dx_want),
        ("mir_dw", vec![Value::F64(x_mir), Value::F64(w_mir)], mir_dw_want),
    ];
    for (name, args, want) in checks {
        assert_close(&format!("vm.{name}"), as_f64(vm.call_by_name(name, args.clone()).expect("vm")), want);
        assert_close(&format!("jit.{name}"), as_f64(jit.call_by_name(name, args).expect("jit")), want);
    }

    let n_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        ..CodegenOptions::default()
    };
    let n_ir = emit_module(&m, &n_opts).expect("native IR");
    let c_harness = format!(
        r#"
#include <math.h>
extern double imm_ov_y(double);
extern double imm_ov_dx(double);
extern double rb_y(double, double);
extern double rb_dx(double, double);
extern double rb_dw(double, double);
extern double mir_y(double, double);
extern double mir_dx(double, double);
extern double mir_dw(double, double);
static int near(double got, double want) {{
    double err = fabs(got - want);
    double lim = 1e-9 + 1e-9 * fmax(fabs(got), fabs(want));
    return err <= lim;
}}
int main(void) {{
    if (!near(imm_ov_y({x_imm:.17e}), {imm_y_want:.17e})) return 1;
    if (!near(imm_ov_dx({x_imm:.17e}), {imm_dx_want:.17e})) return 2;
    if (!near(rb_y({x_rb:.17e}, {w_rb:.17e}), {rb_y_want:.17e})) return 3;
    if (!near(rb_dx({x_rb:.17e}, {w_rb:.17e}), {rb_dx_want:.17e})) return 4;
    if (!near(rb_dw({x_rb:.17e}, {w_rb:.17e}), {rb_dw_want:.17e})) return 5;
    if (!near(mir_y({x_mir:.17e}, {w_mir:.17e}), {mir_y_want:.17e})) return 6;
    if (!near(mir_dx({x_mir:.17e}, {w_mir:.17e}), {mir_dx_want:.17e})) return 7;
    if (!near(mir_dw({x_mir:.17e}, {w_mir:.17e}), {mir_dw_want:.17e})) return 8;
    return 0;
}}
"#
    );
    let out_bin = std::env::temp_dir().join(format!("slime_m02_ad_alias_{}", std::process::id()));
    let bin = compile_native(&n_ir.llvm_ir, &out_bin, &n_opts, Some(&c_harness)).expect("native compile");
    let status = Command::new(&bin.path).status().expect("run native binary");
    let _ = fs::remove_file(&bin.path);
    assert!(status.success(), "native -O3 m02 alias/adj binary failed: {status:?}");
}
