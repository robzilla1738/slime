//! Verifies V02 proved facts passed to LLVM IR and executed natively:
//! - Effect attrs (`memory(none)`, `memory(argmem: read)`, `memory(argmem: readwrite)`,
//!   `mustprogress`, `nosync`, `speculatable`, `willreturn`)
//! - Parameter attrs (`noalias`, `nonnull`, `readonly`, `nocapture`, `align`,
//!   `dereferenceable`, internal scalar `range(...)`)
//! - `!alias.scope` / `!noalias` metadata (preserving `f(&mut out, &x, &x)` aliasing legality!)
//! - Explicit `align` on `alloca`, `load`, and `store`
//! - Negative controls (escaping/extern/trapping/global-writing functions omit pure/noalias attrs)
//! - End-to-end native compile + run for versioned overflow trap, aliased reads, and layout reorder.
#![allow(clippy::unwrap_used, missing_docs)]

use std::fs;
use std::process::Command;

use slime_llvm::{compile_native, emit_module, CodegenOptions, OptLevel, Target};
use slime_mir::{
    BinOp, ConstValue, ExternFnDef, ExternFnId, FieldDef, Function, GlobalDef, GlobalId,
    Module, Operand, Place, Projection, Rvalue, Span, Statement, StructDef, StructId, Terminator,
    TrapCode, Type,
};

fn sp() -> Span {
    Span::synthetic()
}

#[test]
fn emits_effect_noalias_align_range_and_scope_metadata_soundly() {
    let mut m = Module::new("v02_facts");

    // 1. Pure acyclic function: memory(none) mustprogress nosync speculatable willreturn
    let mut pure_fn = Function::new("pure_mix", Type::I32, sp());
    pure_fn.is_pub = true;
    let px = pure_fn.add_param("x", Type::I32, false, sp());
    let py = pure_fn.add_param("y", Type::I32, false, sp());
    let pr = pure_fn.add_local("r", Type::I32, false, sp());
    let bb = pure_fn.add_block();
    pure_fn.entry_block = bb;
    pure_fn.block_mut(bb).push(Statement::Assign {
        place: Place::local(pr),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(px),
            rhs: Operand::copy_local(py),
        },
        span: sp(),
    });
    pure_fn.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(pr),
        span: sp(),
    });
    m.add_function(pure_fn);

    // 2. Internal scalar helper called exclusively with [2, 10] -> range(i32 2, 11)
    let mut helper = Function::new("internal_bounded", Type::I32, sp());
    let hx = helper.add_param("x", Type::I32, false, sp());
    let hbb = helper.add_block();
    helper.entry_block = hbb;
    helper.block_mut(hbb).set_term(Terminator::Return {
        value: Operand::copy_local(hx),
        span: sp(),
    });
    let hid = m.add_function(helper);

    let mut caller = Function::new("call_bounded", Type::I32, sp());
    caller.is_pub = true;
    let cflag = caller.add_param("flag", Type::Bool, false, sp());
    let cr = caller.add_local("r", Type::I32, false, sp());
    let cb0 = caller.add_block();
    let cb1 = caller.add_block();
    let cb2 = caller.add_block();
    let cb3 = caller.add_block();
    caller.entry_block = cb0;
    caller.block_mut(cb0).set_term(Terminator::Branch {
        cond: Operand::copy_local(cflag),
        then_block: cb1,
        else_block: cb2,
        span: sp(),
    });
    caller.block_mut(cb1).set_term(Terminator::Call {
        callee: Operand::FuncRef(hid),
        args: vec![Operand::Const(ConstValue::I32(2))],
        dst: Some(Place::local(cr)),
        next: cb3,
        span: sp(),
    });
    caller.block_mut(cb2).set_term(Terminator::Call {
        callee: Operand::FuncRef(hid),
        args: vec![Operand::Const(ConstValue::I32(10))],
        dst: Some(Place::local(cr)),
        next: cb3,
        span: sp(),
    });
    caller.block_mut(cb3).set_term(Terminator::Return {
        value: Operand::copy_local(cr),
        span: sp(),
    });
    m.add_function(caller);

    // 3. Disjoint (&mut i32, &i32, &i32) writer: emits noalias/nonnull/readonly/align/dereferenceable + !alias.scope
    let mut upd = Function::new("update_disjoint", Type::Unit, sp());
    upd.is_pub = true;
    let u_out = upd.add_param("out", Type::Ref { inner: Box::new(Type::I32), mutable: true }, false, sp());
    let u_a = upd.add_param("a", Type::Ref { inner: Box::new(Type::I32), mutable: false }, false, sp());
    let u_b = upd.add_param("b", Type::Ref { inner: Box::new(Type::I32), mutable: false }, false, sp());
    let va = upd.add_local("va", Type::I32, false, sp());
    let vb = upd.add_local("vb", Type::I32, false, sp());
    let vs = upd.add_local("vs", Type::I32, false, sp());
    let ubb = upd.add_block();
    upd.entry_block = ubb;
    upd.block_mut(ubb).push(Statement::Assign {
        place: Place::local(va),
        rvalue: Rvalue::Use(Operand::Copy(Place { local: u_a, projections: vec![Projection::Deref] })),
        span: sp(),
    });
    upd.block_mut(ubb).push(Statement::Assign {
        place: Place::local(vb),
        rvalue: Rvalue::Use(Operand::Copy(Place { local: u_b, projections: vec![Projection::Deref] })),
        span: sp(),
    });
    upd.block_mut(ubb).push(Statement::Assign {
        place: Place::local(vs),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(va),
            rhs: Operand::copy_local(vb),
        },
        span: sp(),
    });
    upd.block_mut(ubb).push(Statement::Assign {
        place: Place { local: u_out, projections: vec![Projection::Deref] },
        rvalue: Rvalue::Use(Operand::copy_local(vs)),
        span: sp(),
    });
    upd.block_mut(ubb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(),
    });
    m.add_function(upd);

    // 4. Negative control: trapping checked_add + global write must NOT get memory(none)/speculatable/willreturn.
    let g0 = m.add_global(GlobalDef {
        id: GlobalId(0),
        name: "g".into(),
        ty: Type::I32,
        init: ConstValue::I32(0),
        is_param: false,
        is_mut: true,
        span: sp(),
    });
    let mut impure = Function::new("impure_trap_global", Type::I32, sp());
    impure.is_pub = true;
    let ix = impure.add_param("x", Type::I32, false, sp());
    let ir_loc = impure.add_local("r", Type::I32, false, sp());
    let ibb = impure.add_block();
    impure.entry_block = ibb;
    impure.block_mut(ibb).push(Statement::Assign {
        place: Place::local(ir_loc),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(ix),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span: sp(),
    });
    impure.block_mut(ibb).push(Statement::WriteGlobal {
        global: g0,
        value: Operand::copy_local(ir_loc),
        span: sp(),
    });
    impure.block_mut(ibb).set_term(Terminator::Return {
        value: Operand::copy_local(ir_loc),
        span: sp(),
    });
    m.add_function(impure);

    // 5. Negative control: extern-calling function must NOT mark its ref param noalias/nocapture.
    let ext_id = ExternFnId(0);
    m.extern_fns.push(ExternFnDef {
        id: ext_id,
        symbol: "ext_touch".into(),
        library: None,
        params: vec![Type::Ref { inner: Box::new(Type::I32), mutable: true }],
        param_is_mut_ptr: vec![true],
        ret: Type::Unit,
    });
    let mut ext_wrap = Function::new("ext_touch", Type::Unit, sp());
    ext_wrap.extern_c = Some(ext_id);
    ext_wrap.add_param("p", Type::Ref { inner: Box::new(Type::I32), mutable: true }, false, sp());
    let ext_fid = m.add_function(ext_wrap);

    let mut esc = Function::new("escape_to_extern", Type::Unit, sp());
    esc.is_pub = true;
    let ep = esc.add_param("p", Type::Ref { inner: Box::new(Type::I32), mutable: true }, false, sp());
    let eb0 = esc.add_block();
    let eb1 = esc.add_block();
    esc.entry_block = eb0;
    esc.block_mut(eb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(ext_fid),
        args: vec![Operand::copy_local(ep)],
        dst: None,
        next: eb1,
        span: sp(),
    });
    esc.block_mut(eb1).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(),
    });
    m.add_function(esc);

    let ir_o0 = emit_module(
        &m,
        &CodegenOptions {
            target: Target::Native,
            opt_level: OptLevel::O0,
            tree_shake: false,
            ..CodegenOptions::default()
        },
    )
    .expect("emit O0 IR")
    .llvm_ir;
    assert!(ir_o0.contains("range(i32 2, 11) %p0"), "{ir_o0}");

    let ir = emit_module(
        &m,
        &CodegenOptions {
            target: Target::Native,
            opt_level: OptLevel::O3,
            tree_shake: false,
            profile: slime_mir::BuildProfile::Release,
            ..CodegenOptions::default()
        },
    )
    .expect("emit IR")
    .llvm_ir;

    assert!(ir.contains("memory(none)"), "{ir}");
    assert!(ir.contains("speculatable"), "{ir}");
    assert!(ir.contains("willreturn"), "{ir}");
    assert!(ir.contains("memory(argmem: readwrite)"), "{ir}");
    assert!(ir.contains("noalias nonnull nocapture align 4 dereferenceable(4) %p0"), "{ir}");
    assert!(ir.contains("noalias nonnull readonly nocapture align 4 dereferenceable(4) %p1"), "{ir}");
    assert!(ir.contains("noalias nonnull readonly nocapture align 4 dereferenceable(4) %p2"), "{ir}");
    // Under O3, `internal_bounded` is inlined into `call_bounded` (no `call` left).
    let cb_slice = ir
        .split("define i32 @call_bounded")
        .nth(1)
        .and_then(|s| s.split('}').next())
        .expect("call_bounded body");
    assert!(!cb_slice.contains("call i32 @internal_bounded"), "{cb_slice}");
    assert!(ir.contains("!alias.scope"), "{ir}");
    assert!(ir.contains("!noalias"), "{ir}");
    assert!(ir.contains("alloca i32, align 4"), "{ir}");

    // Ensure negative controls stayed conservative.
    let esc_line = ir
        .lines()
        .find(|l| l.contains("@escape_to_extern("))
        .expect("escape_to_extern line");
    assert!(!esc_line.contains("noalias"), "escaped param must not be noalias: {esc_line}");
    assert!(!esc_line.contains("nocapture"), "escaped param must not be nocapture: {esc_line}");
    let imp_line = ir
        .lines()
        .find(|l| l.contains("@impure_trap_global("))
        .expect("impure_trap_global line");
    let imp_gid = imp_line
        .rsplit('#')
        .next()
        .and_then(|s| s.split_whitespace().next())
        .expect("impure attr group id");
    let imp_group_prefix = format!("attributes #{imp_gid} =");
    let imp_group = ir
        .lines()
        .find(|l| l.starts_with(&imp_group_prefix))
        .expect("impure attr group");
    assert!(!imp_group.contains("memory(none)"), "{imp_group}");
    assert!(!imp_group.contains("speculatable"), "{imp_group}");
    assert!(!imp_group.contains("willreturn"), "{imp_group}");
}

#[test]
fn native_execution_preserves_aliased_reads_and_overflow_trap() {
    let mut m = Module::new("v02_exec");

    // Aliased read test: update_disjoint(&mut out, &x, &x) -> out = x + x.
    let mut upd = Function::new("update_disjoint", Type::Unit, sp());
    upd.is_pub = true;
    let u_out = upd.add_param("out", Type::Ref { inner: Box::new(Type::I32), mutable: true }, false, sp());
    let u_a = upd.add_param("a", Type::Ref { inner: Box::new(Type::I32), mutable: false }, false, sp());
    let u_b = upd.add_param("b", Type::Ref { inner: Box::new(Type::I32), mutable: false }, false, sp());
    let va = upd.add_local("va", Type::I32, false, sp());
    let vb = upd.add_local("vb", Type::I32, false, sp());
    let vs = upd.add_local("vs", Type::I32, false, sp());
    let ubb = upd.add_block();
    upd.entry_block = ubb;
    upd.block_mut(ubb).push(Statement::Assign {
        place: Place::local(va),
        rvalue: Rvalue::Use(Operand::Copy(Place { local: u_a, projections: vec![Projection::Deref] })),
        span: sp(),
    });
    upd.block_mut(ubb).push(Statement::Assign {
        place: Place::local(vb),
        rvalue: Rvalue::Use(Operand::Copy(Place { local: u_b, projections: vec![Projection::Deref] })),
        span: sp(),
    });
    upd.block_mut(ubb).push(Statement::Assign {
        place: Place::local(vs),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(va),
            rhs: Operand::copy_local(vb),
        },
        span: sp(),
    });
    upd.block_mut(ubb).push(Statement::Assign {
        place: Place { local: u_out, projections: vec![Projection::Deref] },
        rvalue: Rvalue::Use(Operand::copy_local(vs)),
        span: sp(),
    });
    upd.block_mut(ubb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(),
    });
    m.add_function(upd);

    // Versioned counting loop that MUST trap when acc overflows u64::MAX.
    let mut loop_fn = Function::new("sum_checked", Type::U64, sp());
    loop_fn.is_pub = true;
    let n = loop_fn.add_param("n", Type::U64, false, sp());
    let acc_init = loop_fn.add_param("acc_init", Type::U64, false, sp());
    let i = loop_fn.add_local("i", Type::U64, true, sp());
    let acc = loop_fn.add_local("acc", Type::U64, true, sp());
    let cond = loop_fn.add_local("cond", Type::Bool, false, sp());
    let bp = loop_fn.add_block();
    let bh = loop_fn.add_block();
    let bb = loop_fn.add_block();
    let be = loop_fn.add_block();
    loop_fn.entry_block = bp;
    loop_fn.block_mut(bp).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))),
        span: sp(),
    });
    loop_fn.block_mut(bp).push(Statement::Assign {
        place: Place::local(acc),
        rvalue: Rvalue::Use(Operand::copy_local(acc_init)),
        span: sp(),
    });
    loop_fn.block_mut(bp).set_term(Terminator::Goto(bh));
    loop_fn.block_mut(bh).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::copy_local(n) },
        span: sp(),
    });
    loop_fn.block_mut(bh).set_term(Terminator::Branch { cond: Operand::copy_local(cond), then_block: bb, else_block: be, span: sp() });
    loop_fn.block_mut(bb).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U64(1)) },
        span: sp(),
    });
    loop_fn.block_mut(bb).push(Statement::Assign {
        place: Place::local(acc),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(acc), rhs: Operand::Const(ConstValue::U64(3)) },
        span: sp(),
    });
    loop_fn.block_mut(bb).set_term(Terminator::Goto(bh));
    loop_fn.block_mut(be).set_term(Terminator::Return { value: Operand::copy_local(acc), span: sp() });
    m.add_function(loop_fn);

    // Unused private padded struct to ensure emit_module compiles cleanly with private_layout enabled.
    let ps = m.add_struct(StructDef {
        id: StructId(0),
        name: "PrivPad".into(),
        fields: vec![
            FieldDef { name: "a".into(), ty: Type::Bool, span: sp(), default_value: None },
            FieldDef { name: "b".into(), ty: Type::I64, span: sp(), default_value: None },
            FieldDef { name: "c".into(), ty: Type::Bool, span: sp(), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let mut use_ps = Function::new("use_priv_pad", Type::I64, sp());
    use_ps.is_pub = true;
    let s_l = use_ps.add_local("s", Type::Struct(ps), false, sp());
    let b_l = use_ps.add_local("b", Type::I64, false, sp());
    let ub = use_ps.add_block();
    use_ps.entry_block = ub;
    use_ps.block_mut(ub).push(Statement::Assign {
        place: Place::local(s_l),
        rvalue: Rvalue::Aggregate {
            kind: slime_mir::AggregateKind::Struct(ps),
            operands: vec![
                Operand::Const(ConstValue::Bool(true)),
                Operand::Const(ConstValue::I64(77)),
                Operand::Const(ConstValue::Bool(false)),
            ],
        },
        span: sp(),
    });
    use_ps.block_mut(ub).push(Statement::Assign {
        place: Place::local(b_l),
        rvalue: Rvalue::Use(Operand::Copy(Place { local: s_l, projections: vec![Projection::Field(1)] })),
        span: sp(),
    });
    use_ps.block_mut(ub).set_term(Terminator::Return { value: Operand::copy_local(b_l), span: sp() });
    m.add_function(use_ps);

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        tree_shake: false,
        profile: slime_mir::BuildProfile::Release,
        ..CodegenOptions::default()
    };
    let ir = emit_module(&m, &opts).expect("emit IR").llvm_ir;

    let harness = r#"
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
extern void update_disjoint(int32_t *out, const int32_t *a, const int32_t *b);
extern uint64_t sum_checked(uint64_t n, uint64_t acc_init);
extern int64_t use_priv_pad(void);
int main(int argc, char **argv) {
    if (argc > 1 && argv[1][0] == 'o') {
        volatile uint64_t v = sum_checked(5, UINT64_MAX - 10);
        printf("%llu\n", (unsigned long long)v);
        return 0;
    }
    int32_t x = 21, out = 0;
    update_disjoint(&out, &x, &x);
    uint64_t s = sum_checked(1000, 7);
    int64_t p = use_priv_pad();
    if (out != 42 || s != 3007 || p != 77) return 1;
    printf("OK %d %llu %lld\n", out, (unsigned long long)s, (long long)p);
    return 0;
}
"#;
    let out_dir = std::env::temp_dir().join(format!("v02_exec_{}", std::process::id()));
    fs::create_dir_all(&out_dir).expect("mkdir");
    let exe = out_dir.join("v02_exec");
    compile_native(&ir, &exe, &opts, Some(harness)).expect("compile native");

    let ok = Command::new(&exe).output().expect("run ok");
    assert!(ok.status.success(), "{}", String::from_utf8_lossy(&ok.stderr));
    assert_eq!(String::from_utf8_lossy(&ok.stdout).trim(), "OK 42 3007 77");

    let ovf = Command::new(&exe).arg("ovf").output().expect("run ovf");
    let _ = fs::remove_dir_all(&out_dir);
    assert_eq!(
        ovf.status.code(),
        Some(100 + TrapCode::IntegerOverflow as i32),
        "expected IntegerOverflow trap, stderr={}",
        String::from_utf8_lossy(&ovf.stderr)
    );
}

#[test]
fn defer_canon_nan_skips_interior_ops_and_preserves_bit_exact_boundary() {
    let mut m = Module::new("v02_canon_defer");

    // 1. Interior FP math returning i64: zero intermediate canon-NaN sequences.
    let mut interior = Function::new("fp_interior", Type::I64, sp());
    interior.is_pub = true;
    let x = interior.add_param("x", Type::F64, false, sp());
    let y = interior.add_param("y", Type::F64, false, sp());
    let s = interior.add_local("s", Type::F64, false, sp());
    let p = interior.add_local("p", Type::F64, false, sp());
    let r = interior.add_local("r", Type::I64, false, sp());
    let bb = interior.add_block();
    interior.entry_block = bb;
    interior.block_mut(bb).push(Statement::Assign {
        place: Place::local(s),
        rvalue: Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(x), rhs: Operand::copy_local(y) },
        span: sp(),
    });
    interior.block_mut(bb).push(Statement::Assign {
        place: Place::local(p),
        rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(s), rhs: Operand::Const(ConstValue::F64(2.5)) },
        span: sp(),
    });
    interior.block_mut(bb).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::Cast { kind: slime_mir::CastKind::F64ToI64Checked, operand: Operand::copy_local(p) },
        span: sp(),
    });
    interior.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(r), span: sp() });
    m.add_function(interior);

    // 2. Escaping scalar store to `&mut f32`: canonicalizes exactly once at store boundary.
    let mut store_fn = Function::new("fp_ref_store", Type::Unit, sp());
    store_fn.is_pub = true;
    let out = store_fn.add_param("out", Type::Ref { inner: Box::new(Type::F32), mutable: true }, false, sp());
    let a = store_fn.add_param("a", Type::F32, false, sp());
    let b = store_fn.add_param("b", Type::F32, false, sp());
    let t0 = store_fn.add_local("t0", Type::F32, false, sp());
    let t1 = store_fn.add_local("t1", Type::F32, false, sp());
    let sb = store_fn.add_block();
    store_fn.entry_block = sb;
    store_fn.block_mut(sb).push(Statement::Assign {
        place: Place::local(t0),
        rvalue: Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(a), rhs: Operand::copy_local(b) },
        span: sp(),
    });
    store_fn.block_mut(sb).push(Statement::Assign {
        place: Place::local(t1),
        rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(t0), rhs: Operand::Const(ConstValue::F32(1.5)) },
        span: sp(),
    });
    store_fn.block_mut(sb).push(Statement::Assign {
        place: Place { local: out, projections: vec![Projection::Deref] },
        rvalue: Rvalue::Use(Operand::copy_local(t1)),
        span: sp(),
    });
    store_fn.block_mut(sb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
    m.add_function(store_fn);

    // 3. Negative control: function using from_bits/to_bits keeps eager canonicalization
    //    on arithmetic and preserves raw bit patterns through from_bits -> to_bits.
    let mut bits_fn = Function::new("fp_raw_roundtrip", Type::U64, sp());
    bits_fn.is_pub = true;
    let raw = bits_fn.add_param("raw", Type::U64, false, sp());
    let bf = bits_fn.add_local("bf", Type::F64, false, sp());
    let bu = bits_fn.add_local("bu", Type::U64, false, sp());
    let bbb = bits_fn.add_block();
    bits_fn.entry_block = bbb;
    bits_fn.block_mut(bbb).push(Statement::Assign {
        place: Place::local(bf),
        rvalue: Rvalue::Cast { kind: slime_mir::CastKind::BitsToF64, operand: Operand::copy_local(raw) },
        span: sp(),
    });
    bits_fn.block_mut(bbb).push(Statement::Assign {
        place: Place::local(bu),
        rvalue: Rvalue::Cast { kind: slime_mir::CastKind::F64ToBits, operand: Operand::copy_local(bf) },
        span: sp(),
    });
    bits_fn.block_mut(bbb).set_term(Terminator::Return { value: Operand::copy_local(bu), span: sp() });
    m.add_function(bits_fn);

    let mut add_bits = Function::new("fp_add_bits", Type::U64, sp());
    add_bits.is_pub = true;
    let ar = add_bits.add_param("a", Type::U64, false, sp());
    let br = add_bits.add_param("b", Type::U64, false, sp());
    let af = add_bits.add_local("af", Type::F64, false, sp());
    let bfl = add_bits.add_local("bfl", Type::F64, false, sp());
    let sf = add_bits.add_local("sf", Type::F64, false, sp());
    let out_u = add_bits.add_local("out_u", Type::U64, false, sp());
    let abb = add_bits.add_block();
    add_bits.entry_block = abb;
    add_bits.block_mut(abb).push(Statement::Assign {
        place: Place::local(af),
        rvalue: Rvalue::Cast { kind: slime_mir::CastKind::BitsToF64, operand: Operand::copy_local(ar) },
        span: sp(),
    });
    add_bits.block_mut(abb).push(Statement::Assign {
        place: Place::local(bfl),
        rvalue: Rvalue::Cast { kind: slime_mir::CastKind::BitsToF64, operand: Operand::copy_local(br) },
        span: sp(),
    });
    add_bits.block_mut(abb).push(Statement::Assign {
        place: Place::local(sf),
        rvalue: Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(af), rhs: Operand::copy_local(bfl) },
        span: sp(),
    });
    add_bits.block_mut(abb).push(Statement::Assign {
        place: Place::local(out_u),
        rvalue: Rvalue::Cast { kind: slime_mir::CastKind::F64ToBits, operand: Operand::copy_local(sf) },
        span: sp(),
    });
    add_bits.block_mut(abb).set_term(Terminator::Return { value: Operand::copy_local(out_u), span: sp() });
    m.add_function(add_bits);

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        tree_shake: false,
        profile: slime_mir::BuildProfile::Release,
        ..CodegenOptions::default()
    };
    let ir = emit_module(&m, &opts).expect("emit IR").llvm_ir;

    let fn_body = |name: &str| {
        ir.split("define ")
            .find(|s| s.contains(&format!("@{name}(")))
            .and_then(|s| s.split('}').next())
            .expect(name)
    };
    assert_eq!(fn_body("fp_interior").matches("fcmp uno ").count(), 0);
    assert_eq!(fn_body("fp_ref_store").matches("fcmp uno float").count(), 1);
    assert_eq!(fn_body("fp_add_bits").matches("fcmp uno double").count(), 1);

    let harness = r#"
#include <stdint.h>
#include <stdio.h>
#include <string.h>
extern void fp_ref_store(float *out, float a, float b);
extern uint64_t fp_raw_roundtrip(uint64_t raw);
extern uint64_t fp_add_bits(uint64_t a, uint64_t b);
int main(void) {
    uint64_t neg_qnan = 0xfff8000000001234ULL;
    uint64_t pos_snan = 0x7ff0000000000001ULL;
    if (fp_raw_roundtrip(neg_qnan) != neg_qnan) return 1;
    if (fp_add_bits(neg_qnan, 0x3ff0000000000000ULL) != 0x7ff8000000000000ULL) return 2;
    if (fp_add_bits(pos_snan, 0x3ff0000000000000ULL) != 0x7ff8000000000000ULL) return 4;
    if (fp_add_bits(0x7ff0000000000000ULL, 0x3ff0000000000000ULL) != 0x7ff0000000000000ULL) return 5;
    float nan_in, out = 0.0f;
    uint32_t bad = 0xffc01234U, got = 0;
    memcpy(&nan_in, &bad, 4);
    fp_ref_store(&out, nan_in, 1.0f);
    memcpy(&got, &out, 4);
    if (got != 0x7fc00000U) return 3;
    uint32_t snan = 0xff800001U;
    memcpy(&nan_in, &snan, 4);
    fp_ref_store(&out, nan_in, 1.0f);
    memcpy(&got, &out, 4);
    if (got != 0x7fc00000U) return 6;
    return 0;
}
"#;
    let out_dir = std::env::temp_dir().join(format!("v02_canon_{}", std::process::id()));
    fs::create_dir_all(&out_dir).expect("mkdir");
    let exe = out_dir.join("v02_canon");
    compile_native(&ir, &exe, &opts, Some(harness)).expect("compile native");
    let st = Command::new(&exe).status().expect("run");
    let _ = fs::remove_dir_all(&out_dir);
    assert!(st.success(), "native canon boundary test failed: {st}");
}
