//! T10 4-backend test: atomic `Shared<T>`, borrowed `dyn Trait`, owned `Box<dyn Trait>`,
//! stored/returned `Fn` / `FnMut` / `FnOnce` closures, `@no_alloc` / `@gpu` rejection,
//! `tree_shake` preservation, native `-O0` ASan/UBSan + `-O3`, freestanding `wasm32`,
//! and `packages/order_policy` `734 B` release invariant.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_llvm::{emit_module, CodegenOptions, OptLevel, Target, TrapMode};
use slime_mir::{
    check_gpu, check_no_alloc, tree_shake, verify_module, AggregateKind, BinOp, ConstValue,
    FatPtrDef, FieldDef, Function, GlobalDef, GpuStage, MirIntrinsic, Module, Operand, Place,
    Rvalue, Span, Statement, StructDef, Terminator, TrapCode, Type, VtableDef,
};
use slime_vm::{Value, Vm, VmError};

fn sp() -> Span {
    Span::new(0, 0, 1)
}

struct CleanDir(PathBuf);
impl Drop for CleanDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn temp_dir(label: &str) -> CleanDir {
    let d = env::temp_dir().join(format!(
        "slime_t10_llvm_{label}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |t| t.as_nanos())
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    CleanDir(d)
}

/// Builds a rich T10 MIR module exercising `Shared<T>`, borrowed `dyn Shape`, owned `Box<dyn Shape>`,
/// stored `Fn`, `FnMut`, and `FnOnce` closures with drop glue and global drop counters.
fn build_t10_module() -> Module {
    let mut m = Module::new("t10_shared_dyn_closures");

    let g_drops = m.add_global(GlobalDef {
        id: slime_mir::GlobalId(0),
        name: "drops".into(),
        ty: Type::U64,
        init: ConstValue::U64(0),
        is_param: false,
        is_mut: true,
        span: sp(),
    });

    // Structs
    let payload_sid = m.add_struct(StructDef {
        id: slime_mir::StructId(0),
        name: "Payload".into(),
        fields: vec![
            FieldDef { name: "a".into(), ty: Type::I64, span: sp(), default_value: None },
            FieldDef { name: "b".into(), ty: Type::I64, span: sp(), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let shared_sid = m.add_struct(StructDef {
        id: slime_mir::StructId(0),
        name: "SharedPayload".into(),
        fields: vec![FieldDef { name: "ptr".into(), ty: Type::U64, span: sp(), default_value: None }],
        is_copy: false,
        is_world: false,
        span: sp(),
    });
    m.shared_structs.insert(shared_sid, Type::Struct(payload_sid));

    let circle_sid = m.add_struct(StructDef {
        id: slime_mir::StructId(0),
        name: "Circle".into(),
        fields: vec![FieldDef { name: "r".into(), ty: Type::I32, span: sp(), default_value: None }],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let rect_sid = m.add_struct(StructDef {
        id: slime_mir::StructId(0),
        name: "Rect".into(),
        fields: vec![
            FieldDef { name: "w".into(), ty: Type::I32, span: sp(), default_value: None },
            FieldDef { name: "h".into(), ty: Type::I32, span: sp(), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let dyn_ref_sid = m.add_struct(StructDef {
        id: slime_mir::StructId(0),
        name: "DynShape".into(),
        fields: vec![
            FieldDef { name: "data".into(), ty: Type::U64, span: sp(), default_value: None },
            FieldDef { name: "vtable".into(), ty: Type::U64, span: sp(), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    m.fat_ptr_structs.insert(dyn_ref_sid, FatPtrDef { owned: false });

    let box_dyn_sid = m.add_struct(StructDef {
        id: slime_mir::StructId(0),
        name: "BoxDynShape".into(),
        fields: vec![
            FieldDef { name: "data".into(), ty: Type::U64, span: sp(), default_value: None },
            FieldDef { name: "vtable".into(), ty: Type::U64, span: sp(), default_value: None },
        ],
        is_copy: false,
        is_world: false,
        span: sp(),
    });
    m.fat_ptr_structs.insert(box_dyn_sid, FatPtrDef { owned: true });

    let holder_sid = m.add_struct(StructDef {
        id: slime_mir::StructId(0),
        name: "FnHolder".into(),
        fields: vec![FieldDef {
            name: "cb".into(),
            ty: Type::Struct(box_dyn_sid),
            span: sp(),
            default_value: None,
        }],
        is_copy: false,
        is_world: false,
        span: sp(),
    });

    // Helper: bump global `drops` by `inc`.
    let make_bump_drop = |m: &mut Module, name: &str, param_ty: Type, inc: u64| {
        let mut f = Function::new(name, Type::Unit, sp());
        f.add_param("x", param_ty, false, sp());
        let g = f.add_local("g", Type::U64, false, sp());
        let n = f.add_local("n", Type::U64, false, sp());
        let bb = f.add_block();
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(g),
            rvalue: Rvalue::ReadGlobal(g_drops),
            span: sp(),
        });
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(n),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::WrapAdd,
                lhs: Operand::copy_local(g),
                rhs: Operand::Const(ConstValue::U64(inc)),
            },
            span: sp(),
        });
        f.block_mut(bb).push(Statement::WriteGlobal {
            global: g_drops,
            value: Operand::copy_local(n),
            span: sp(),
        });
        f.block_mut(bb).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: sp(),
        });
        m.add_function(f)
    };

    let drop_payload = make_bump_drop(&mut m, "drop_payload", Type::Struct(payload_sid), 1);
    let drop_circle = make_bump_drop(
        &mut m,
        "drop_circle",
        Type::Ref { mutable: false, inner: Box::new(Type::Struct(circle_sid)) },
        10,
    );
    let drop_rect = make_bump_drop(
        &mut m,
        "drop_rect",
        Type::Ref { mutable: false, inner: Box::new(Type::Struct(rect_sid)) },
        100,
    );
    let drop_env = make_bump_drop(
        &mut m,
        "drop_env",
        Type::Ref { mutable: false, inner: Box::new(Type::I64) },
        1000,
    );

    // Concrete methods
    let circle_area = {
        let mut f = Function::new("circle_area", Type::I32, sp());
        let s = f.add_param("c", Type::Ref { mutable: false, inner: Box::new(Type::Struct(circle_sid)) }, false, sp());
        let k = f.add_param("k", Type::I32, false, sp());
        let r = f.add_local("r", Type::I32, false, sp());
        let r2 = f.add_local("r2", Type::I32, false, sp());
        let res = f.add_local("res", Type::I32, false, sp());
        let bb = f.add_block();
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(r),
            rvalue: Rvalue::Use(Operand::Copy(Place::local(s).deref().field(0))),
            span: sp(),
        });
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(r2),
            rvalue: Rvalue::BinaryOp { op: BinOp::WrapMul, lhs: Operand::copy_local(r), rhs: Operand::copy_local(r) },
            span: sp(),
        });
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(res),
            rvalue: Rvalue::BinaryOp { op: BinOp::WrapMul, lhs: Operand::copy_local(r2), rhs: Operand::copy_local(k) },
            span: sp(),
        });
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(res), span: sp() });
        m.add_function(f)
    };
    let rect_area = {
        let mut f = Function::new("rect_area", Type::I32, sp());
        let s = f.add_param("r", Type::Ref { mutable: false, inner: Box::new(Type::Struct(rect_sid)) }, false, sp());
        let k = f.add_param("k", Type::I32, false, sp());
        let w = f.add_local("w", Type::I32, false, sp());
        let h = f.add_local("h", Type::I32, false, sp());
        let wh = f.add_local("wh", Type::I32, false, sp());
        let res = f.add_local("res", Type::I32, false, sp());
        let bb = f.add_block();
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(w),
            rvalue: Rvalue::Use(Operand::Copy(Place::local(s).deref().field(0))),
            span: sp(),
        });
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(h),
            rvalue: Rvalue::Use(Operand::Copy(Place::local(s).deref().field(1))),
            span: sp(),
        });
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(wh),
            rvalue: Rvalue::BinaryOp { op: BinOp::WrapMul, lhs: Operand::copy_local(w), rhs: Operand::copy_local(h) },
            span: sp(),
        });
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(res),
            rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(wh), rhs: Operand::copy_local(k) },
            span: sp(),
        });
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(res), span: sp() });
        m.add_function(f)
    };
    let fn_imm_impl = {
        // Fn(i32) -> i32 capturing i64 offset.
        let mut f = Function::new("fn_imm_impl", Type::I32, sp());
        let env = f.add_param("env", Type::Ref { mutable: false, inner: Box::new(Type::I64) }, false, sp());
        let x = f.add_param("x", Type::I32, false, sp());
        let ev = f.add_local("ev", Type::I64, false, sp());
        let ei = f.add_local("ei", Type::I32, false, sp());
        let out = f.add_local("out", Type::I32, false, sp());
        let bb = f.add_block();
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(ev),
            rvalue: Rvalue::Use(Operand::Copy(Place::local(env).deref())),
            span: sp(),
        });
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(ei),
            rvalue: Rvalue::Cast { kind: slime_mir::CastKind::I64ToI32Trunc, operand: Operand::copy_local(ev) },
            span: sp(),
        });
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(out),
            rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(ei), rhs: Operand::copy_local(x) },
            span: sp(),
        });
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp() });
        m.add_function(f)
    };
    let fn_mut_impl = {
        // FnMut(i32) -> i32 accumulating inside mutable captured i64.
        let mut f = Function::new("fn_mut_impl", Type::I32, sp());
        let env = f.add_param("env", Type::Ref { mutable: true, inner: Box::new(Type::I64) }, true, sp());
        let x = f.add_param("x", Type::I32, false, sp());
        let cur = f.add_local("cur", Type::I64, false, sp());
        let x64 = f.add_local("x64", Type::I64, false, sp());
        let next = f.add_local("next", Type::I64, false, sp());
        let out = f.add_local("out", Type::I32, false, sp());
        let bb = f.add_block();
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(cur),
            rvalue: Rvalue::Use(Operand::Copy(Place::local(env).deref())),
            span: sp(),
        });
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(x64),
            rvalue: Rvalue::Cast { kind: slime_mir::CastKind::I32ToI64, operand: Operand::copy_local(x) },
            span: sp(),
        });
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(next),
            rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(cur), rhs: Operand::copy_local(x64) },
            span: sp(),
        });
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(env).deref(),
            rvalue: Rvalue::Use(Operand::copy_local(next)),
            span: sp(),
        });
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(out),
            rvalue: Rvalue::Cast { kind: slime_mir::CastKind::I64ToI32Trunc, operand: Operand::copy_local(next) },
            span: sp(),
        });
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp() });
        m.add_function(f)
    };

    let vt_circle = m.add_vtable(VtableDef {
        id: slime_mir::VtableId(0),
        concrete_ty: Type::Struct(circle_sid),
        drop_fn: Some(drop_circle),
        methods: vec![circle_area],
    });
    let vt_rect = m.add_vtable(VtableDef {
        id: slime_mir::VtableId(0),
        concrete_ty: Type::Struct(rect_sid),
        drop_fn: Some(drop_rect),
        methods: vec![rect_area],
    });
    let vt_fn_imm = m.add_vtable(VtableDef {
        id: slime_mir::VtableId(0),
        concrete_ty: Type::I64,
        drop_fn: Some(drop_env),
        methods: vec![fn_imm_impl],
    });
    let vt_fn_mut = m.add_vtable(VtableDef {
        id: slime_mir::VtableId(0),
        concrete_ty: Type::I64,
        drop_fn: Some(drop_env),
        methods: vec![fn_mut_impl],
    });

    // Intrinsics
    let add_intr = |m: &mut Module, name: &str, params: Vec<(&str, Type)>, ret: Type, intr: MirIntrinsic| {
        let mut f = Function::new(name, ret, sp());
        for (pn, pt) in params {
            f.add_param(pn, pt, false, sp());
        }
        f.intrinsic = Some(intr);
        m.add_function(f)
    };

    let sh_new = add_intr(&mut m, "sh_new", vec![("v", Type::Struct(payload_sid))], Type::Struct(shared_sid), MirIntrinsic::SharedNew { inner_ty: Type::Struct(payload_sid), shared_struct: shared_sid });
    let sh_clone = add_intr(&mut m, "sh_clone", vec![("s", Type::Struct(shared_sid))], Type::Struct(shared_sid), MirIntrinsic::SharedClone { shared_struct: shared_sid });
    let sh_get = add_intr(&mut m, "sh_get", vec![("s", Type::Struct(shared_sid))], Type::Struct(payload_sid), MirIntrinsic::SharedGet { inner_ty: Type::Struct(payload_sid), shared_struct: shared_sid });
    let sh_rc = add_intr(&mut m, "sh_rc", vec![("s", Type::Struct(shared_sid))], Type::U64, MirIntrinsic::SharedRefCount { shared_struct: shared_sid });
    let sh_drop = add_intr(&mut m, "sh_drop", vec![("s", Type::Struct(shared_sid))], Type::Unit, MirIntrinsic::SharedDrop { inner_ty: Type::Struct(payload_sid), shared_struct: shared_sid, drop_fn: Some(drop_payload) });

    let mk_dyn_c = add_intr(&mut m, "mk_dyn_c", vec![("c", Type::Ref { mutable: false, inner: Box::new(Type::Struct(circle_sid)) })], Type::Struct(dyn_ref_sid), MirIntrinsic::FatPtrMake { fat_struct: dyn_ref_sid, vtable: vt_circle, data_ty: Type::Struct(circle_sid), owned: false });
    let mk_dyn_r = add_intr(&mut m, "mk_dyn_r", vec![("r", Type::Ref { mutable: false, inner: Box::new(Type::Struct(rect_sid)) })], Type::Struct(dyn_ref_sid), MirIntrinsic::FatPtrMake { fat_struct: dyn_ref_sid, vtable: vt_rect, data_ty: Type::Struct(rect_sid), owned: false });
    let call_dyn = add_intr(&mut m, "call_dyn", vec![("d", Type::Struct(dyn_ref_sid)), ("k", Type::I32)], Type::I32, MirIntrinsic::FatPtrCall { fat_struct: dyn_ref_sid, method_index: 0, consumes: false });

    let mk_box_c = add_intr(&mut m, "mk_box_c", vec![("c", Type::Struct(circle_sid))], Type::Struct(box_dyn_sid), MirIntrinsic::FatPtrMake { fat_struct: box_dyn_sid, vtable: vt_circle, data_ty: Type::Struct(circle_sid), owned: true });
    let mk_box_r = add_intr(&mut m, "mk_box_r", vec![("r", Type::Struct(rect_sid))], Type::Struct(box_dyn_sid), MirIntrinsic::FatPtrMake { fat_struct: box_dyn_sid, vtable: vt_rect, data_ty: Type::Struct(rect_sid), owned: true });
    let mk_fn_imm = add_intr(&mut m, "mk_fn_imm", vec![("e", Type::I64)], Type::Struct(box_dyn_sid), MirIntrinsic::FatPtrMake { fat_struct: box_dyn_sid, vtable: vt_fn_imm, data_ty: Type::I64, owned: true });
    let mk_fn_mut = add_intr(&mut m, "mk_fn_mut", vec![("e", Type::I64)], Type::Struct(box_dyn_sid), MirIntrinsic::FatPtrMake { fat_struct: box_dyn_sid, vtable: vt_fn_mut, data_ty: Type::I64, owned: true });
    let call_box = add_intr(&mut m, "call_box", vec![("d", Type::Struct(box_dyn_sid)), ("k", Type::I32)], Type::I32, MirIntrinsic::FatPtrCall { fat_struct: box_dyn_sid, method_index: 0, consumes: false });
    let call_once = add_intr(&mut m, "call_once", vec![("d", Type::Struct(box_dyn_sid)), ("k", Type::I32)], Type::I32, MirIntrinsic::FatPtrCall { fat_struct: box_dyn_sid, method_index: 0, consumes: true });
    let drop_box = add_intr(&mut m, "drop_box", vec![("d", Type::Struct(box_dyn_sid))], Type::Unit, MirIntrinsic::FatPtrDrop { fat_struct: box_dyn_sid });

    // Factory returning a struct holding a stored Fn closure!
    let make_holder = {
        let mut f = Function::new("make_holder", Type::Struct(holder_sid), sp());
        let base = f.add_param("base", Type::I64, false, sp());
        let cb = f.add_local("cb", Type::Struct(box_dyn_sid), false, sp());
        let h = f.add_local("h", Type::Struct(holder_sid), false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(mk_fn_imm),
            args: vec![Operand::copy_local(base)],
            dst: Some(Place::local(cb)),
            next: b1,
            span: sp(),
        });
        f.block_mut(b1).push(Statement::Assign {
            place: Place::local(h),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Struct(holder_sid),
                operands: vec![Operand::move_local(cb)],
            },
            span: sp(),
        });
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::move_local(h), span: sp() });
        m.add_function(f)
    };

    // Main exported scenario returning a packed deterministic checksum `i64`:
    //   Shared rc1=1, rc2=2, get=30+12=42, drop->rc=1, drop->drops+=1
    //   dyn Circle(r=3,k=4)=36 + dyn Rect(w=5,h=6,k=2)=32 -> 68 (0 allocs)
    //   Box<dyn Circle(r=2,k=5)>=20, Box<dyn Rect(w=3,h=4,k=1)>=13, drops+=110
    //   FnHolder(100)(7)=107, FnOnce drops+=1000
    //   FnMut(10): call(5)=15, call(7)=22, call(3)=25 -> 62, drop drops+=1000
    //   total drops = 1 + 10 + 100 + 1000 + 1000 = 2111
    //   checksum = 42 + 68 + 20 + 13 + 107 + 62 + 2111 = 2423
    let entry_fn = {
        let mut f = Function::new("run_t10", Type::I64, sp());
        f.is_pub = true;
        let p = f.add_local("p", Type::Struct(payload_sid), false, sp());
        let s1 = f.add_local("s1", Type::Struct(shared_sid), false, sp());
        let s2 = f.add_local("s2", Type::Struct(shared_sid), false, sp());
        let rc1 = f.add_local("rc1", Type::U64, false, sp());
        let rc2 = f.add_local("rc2", Type::U64, false, sp());
        let rc3 = f.add_local("rc3", Type::U64, false, sp());
        let pv = f.add_local("pv", Type::Struct(payload_sid), false, sp());
        let psum = f.add_local("psum", Type::I64, false, sp());

        let c = f.add_local("c", Type::Struct(circle_sid), false, sp());
        let r = f.add_local("r", Type::Struct(rect_sid), false, sp());
        let rc_ref = f.add_local("rc_ref", Type::Ref { mutable: false, inner: Box::new(Type::Struct(circle_sid)) }, false, sp());
        let rr_ref = f.add_local("rr_ref", Type::Ref { mutable: false, inner: Box::new(Type::Struct(rect_sid)) }, false, sp());
        let dc = f.add_local("dc", Type::Struct(dyn_ref_sid), false, sp());
        let dr = f.add_local("dr", Type::Struct(dyn_ref_sid), false, sp());
        let a1 = f.add_local("a1", Type::I32, false, sp());
        let a2 = f.add_local("a2", Type::I32, false, sp());

        let bc = f.add_local("bc", Type::Struct(box_dyn_sid), false, sp());
        let br = f.add_local("br", Type::Struct(box_dyn_sid), false, sp());
        let b1 = f.add_local("b1", Type::I32, false, sp());
        let b2 = f.add_local("b2", Type::I32, false, sp());

        let holder = f.add_local("holder", Type::Struct(holder_sid), false, sp());
        let h_out = f.add_local("h_out", Type::I32, false, sp());

        let fm = f.add_local("fm", Type::Struct(box_dyn_sid), false, sp());
        let m1 = f.add_local("m1", Type::I32, false, sp());
        let m2 = f.add_local("m2", Type::I32, false, sp());
        let m3 = f.add_local("m3", Type::I32, false, sp());

        let drops_v = f.add_local("drops_v", Type::U64, false, sp());
        let acc = f.add_local("acc", Type::I64, true, sp());
        let tmp = f.add_local("tmp", Type::I64, false, sp());

        let blks: Vec<_> = (0..22).map(|_| f.add_block()).collect();
        f.block_mut(blks[0]).push(Statement::WriteGlobal { global: g_drops, value: Operand::Const(ConstValue::U64(0)), span: sp() });
        f.block_mut(blks[0]).push(Statement::Assign {
            place: Place::local(p),
            rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(payload_sid), operands: vec![Operand::Const(ConstValue::I64(30)), Operand::Const(ConstValue::I64(12))] },
            span: sp(),
        });
        f.block_mut(blks[0]).set_term(Terminator::Call { callee: Operand::FuncRef(sh_new), args: vec![Operand::copy_local(p)], dst: Some(Place::local(s1)), next: blks[1], span: sp() });
        f.block_mut(blks[1]).set_term(Terminator::Call { callee: Operand::FuncRef(sh_rc), args: vec![Operand::copy_local(s1)], dst: Some(Place::local(rc1)), next: blks[2], span: sp() });
        f.block_mut(blks[2]).set_term(Terminator::Call { callee: Operand::FuncRef(sh_clone), args: vec![Operand::copy_local(s1)], dst: Some(Place::local(s2)), next: blks[3], span: sp() });
        f.block_mut(blks[3]).set_term(Terminator::Call { callee: Operand::FuncRef(sh_rc), args: vec![Operand::copy_local(s2)], dst: Some(Place::local(rc2)), next: blks[4], span: sp() });
        f.block_mut(blks[4]).set_term(Terminator::Call { callee: Operand::FuncRef(sh_get), args: vec![Operand::copy_local(s2)], dst: Some(Place::local(pv)), next: blks[5], span: sp() });
        f.block_mut(blks[5]).set_term(Terminator::Call { callee: Operand::FuncRef(sh_drop), args: vec![Operand::move_local(s2)], dst: None, next: blks[6], span: sp() });
        f.block_mut(blks[6]).set_term(Terminator::Call { callee: Operand::FuncRef(sh_rc), args: vec![Operand::copy_local(s1)], dst: Some(Place::local(rc3)), next: blks[7], span: sp() });
        f.block_mut(blks[7]).set_term(Terminator::Call { callee: Operand::FuncRef(sh_drop), args: vec![Operand::move_local(s1)], dst: None, next: blks[8], span: sp() });

        // Borrowed dyn Shape (zero heap allocs)
        f.block_mut(blks[8]).push(Statement::Assign { place: Place::local(c), rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(circle_sid), operands: vec![Operand::Const(ConstValue::I32(3))] }, span: sp() });
        f.block_mut(blks[8]).push(Statement::Assign { place: Place::local(r), rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(rect_sid), operands: vec![Operand::Const(ConstValue::I32(5)), Operand::Const(ConstValue::I32(6))] }, span: sp() });
        f.block_mut(blks[8]).push(Statement::Assign { place: Place::local(rc_ref), rvalue: Rvalue::Borrow { mutable: false, place: Place::local(c) }, span: sp() });
        f.block_mut(blks[8]).push(Statement::Assign { place: Place::local(rr_ref), rvalue: Rvalue::Borrow { mutable: false, place: Place::local(r) }, span: sp() });
        f.block_mut(blks[8]).set_term(Terminator::Call { callee: Operand::FuncRef(mk_dyn_c), args: vec![Operand::copy_local(rc_ref)], dst: Some(Place::local(dc)), next: blks[9], span: sp() });
        f.block_mut(blks[9]).set_term(Terminator::Call { callee: Operand::FuncRef(mk_dyn_r), args: vec![Operand::copy_local(rr_ref)], dst: Some(Place::local(dr)), next: blks[10], span: sp() });
        f.block_mut(blks[10]).set_term(Terminator::Call { callee: Operand::FuncRef(call_dyn), args: vec![Operand::copy_local(dc), Operand::Const(ConstValue::I32(4))], dst: Some(Place::local(a1)), next: blks[11], span: sp() });
        f.block_mut(blks[11]).set_term(Terminator::Call { callee: Operand::FuncRef(call_dyn), args: vec![Operand::copy_local(dr), Operand::Const(ConstValue::I32(2))], dst: Some(Place::local(a2)), next: blks[12], span: sp() });

        // Owned Box<dyn Shape> with drop glue
        f.block_mut(blks[12]).push(Statement::Assign { place: Place::local(c), rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(circle_sid), operands: vec![Operand::Const(ConstValue::I32(2))] }, span: sp() });
        f.block_mut(blks[12]).push(Statement::Assign { place: Place::local(r), rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(rect_sid), operands: vec![Operand::Const(ConstValue::I32(3)), Operand::Const(ConstValue::I32(4))] }, span: sp() });
        f.block_mut(blks[12]).set_term(Terminator::Call { callee: Operand::FuncRef(mk_box_c), args: vec![Operand::copy_local(c)], dst: Some(Place::local(bc)), next: blks[13], span: sp() });
        f.block_mut(blks[13]).set_term(Terminator::Call { callee: Operand::FuncRef(mk_box_r), args: vec![Operand::copy_local(r)], dst: Some(Place::local(br)), next: blks[14], span: sp() });
        f.block_mut(blks[14]).set_term(Terminator::Call { callee: Operand::FuncRef(call_box), args: vec![Operand::copy_local(bc), Operand::Const(ConstValue::I32(5))], dst: Some(Place::local(b1)), next: blks[15], span: sp() });
        f.block_mut(blks[15]).set_term(Terminator::Call { callee: Operand::FuncRef(call_box), args: vec![Operand::copy_local(br), Operand::Const(ConstValue::I32(1))], dst: Some(Place::local(b2)), next: blks[16], span: sp() });
        f.block_mut(blks[16]).set_term(Terminator::Call { callee: Operand::FuncRef(drop_box), args: vec![Operand::move_local(bc)], dst: None, next: blks[17], span: sp() });
        f.block_mut(blks[17]).set_term(Terminator::Call { callee: Operand::FuncRef(drop_box), args: vec![Operand::move_local(br)], dst: None, next: blks[18], span: sp() });

        // Stored Fn in struct returned from make_holder, invoked via consuming FnOnce (`call_once`).
        f.block_mut(blks[18]).set_term(Terminator::Call { callee: Operand::FuncRef(make_holder), args: vec![Operand::Const(ConstValue::I64(100))], dst: Some(Place::local(holder)), next: blks[19], span: sp() });
        f.block_mut(blks[19]).set_term(Terminator::Call { callee: Operand::FuncRef(call_once), args: vec![Operand::Move(Place::local(holder).field(0)), Operand::Const(ConstValue::I32(7))], dst: Some(Place::local(h_out)), next: blks[20], span: sp() });

        // FnMut closure mutating captured state across 3 calls.
        f.block_mut(blks[20]).set_term(Terminator::Call { callee: Operand::FuncRef(mk_fn_mut), args: vec![Operand::Const(ConstValue::I64(10))], dst: Some(Place::local(fm)), next: blks[21], span: sp() });

        let extra: Vec<_> = (0..5).map(|_| f.add_block()).collect();
        f.block_mut(blks[21]).set_term(Terminator::Call { callee: Operand::FuncRef(call_box), args: vec![Operand::copy_local(fm), Operand::Const(ConstValue::I32(5))], dst: Some(Place::local(m1)), next: extra[0], span: sp() });
        f.block_mut(extra[0]).set_term(Terminator::Call { callee: Operand::FuncRef(call_box), args: vec![Operand::copy_local(fm), Operand::Const(ConstValue::I32(7))], dst: Some(Place::local(m2)), next: extra[1], span: sp() });
        f.block_mut(extra[1]).set_term(Terminator::Call { callee: Operand::FuncRef(call_box), args: vec![Operand::copy_local(fm), Operand::Const(ConstValue::I32(3))], dst: Some(Place::local(m3)), next: extra[2], span: sp() });
        f.block_mut(extra[2]).set_term(Terminator::Call { callee: Operand::FuncRef(drop_box), args: vec![Operand::move_local(fm)], dst: None, next: extra[3], span: sp() });
        f.block_mut(extra[3]).push(Statement::Assert { cond: Operand::copy_local(rc1), code: TrapCode::AssertFailed, span: sp() });
        // Actually use proper boolean assertions!
        f.block_mut(extra[3]).stmts.pop();
        let assert_eq_u64 = |blk: &mut slime_mir::BasicBlock, a: slime_mir::LocalId, b: u64, tmp_id: slime_mir::LocalId| {
            blk.push(Statement::Assign { place: Place::local(tmp_id), rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(a), rhs: Operand::Const(ConstValue::U64(b)) }, span: sp() });
            blk.push(Statement::Assert { cond: Operand::copy_local(tmp_id), code: TrapCode::AssertFailed, span: sp() });
        };
        let chk = f.add_local("chk", Type::Bool, false, sp());
        let blk3 = f.block_mut(extra[3]);
        assert_eq_u64(blk3, rc1, 1, chk);
        assert_eq_u64(blk3, rc2, 2, chk);
        assert_eq_u64(blk3, rc3, 1, chk);
        blk3.push(Statement::Assign { place: Place::local(psum), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::Copy(Place::local(pv).field(0)), rhs: Operand::Copy(Place::local(pv).field(1)) }, span: sp() });
        blk3.push(Statement::Assign { place: Place::local(drops_v), rvalue: Rvalue::ReadGlobal(g_drops), span: sp() });
        blk3.push(Statement::Assign { place: Place::local(acc), rvalue: Rvalue::Use(Operand::copy_local(psum)), span: sp() });
        for id in [a1, a2, b1, b2, h_out, m1, m2, m3] {
            blk3.push(Statement::Assign { place: Place::local(tmp), rvalue: Rvalue::Cast { kind: slime_mir::CastKind::I32ToI64, operand: Operand::copy_local(id) }, span: sp() });
            blk3.push(Statement::Assign { place: Place::local(acc), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(acc), rhs: Operand::copy_local(tmp) }, span: sp() });
        }
        blk3.push(Statement::Assign { place: Place::local(tmp), rvalue: Rvalue::Cast { kind: slime_mir::CastKind::U64ToI64Checked, operand: Operand::copy_local(drops_v) }, span: sp() });
        blk3.push(Statement::Assign { place: Place::local(acc), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(acc), rhs: Operand::copy_local(tmp) }, span: sp() });
        blk3.set_term(Terminator::Return { value: Operand::copy_local(acc), span: sp() });
        f.block_mut(extra[4]).set_term(Terminator::Unreachable { span: sp() });
        m.add_function(f)
    };
    m.entry_points = vec![entry_fn];
    m
}

#[test]
fn t10_four_backend_parity_asan_o3_and_wasm32() {
    let m = build_t10_module();
    verify_module(&m).expect("verify T10 module");

    // 1. slime-vm
    let mut vm = Vm::new(&m);
    let vm_out = vm.call_by_name("run_t10", vec![]).expect("vm run_t10");
    assert_eq!(vm_out, Value::I64(2423));
    assert_eq!(vm.alloc_count, vm.free_count, "VM leaked allocations");

    // 2. Native LLVM -O0 + ASan/UBSan and -O3
    let dir = temp_dir("native");
    let harness = r#"
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
void __slime_trap(int32_t code) { fprintf(stderr, "trap %d\n", code); abort(); }
extern int64_t run_t10(void);
int main(void) {
    int64_t r = run_t10();
    printf("%lld\n", (long long)r);
    return r == 2423 ? 0 : 1;
}
"#;
    let hc = dir.0.join("harness.c");
    fs::write(&hc, harness).expect("write harness");
    for (label, opt, san) in [("asan", OptLevel::O0, true), ("o3", OptLevel::O3, false)] {
        let opts = CodegenOptions {
            target: Target::Native,
            opt_level: opt,
            trap_mode: TrapMode::TrapCode,
            ..CodegenOptions::default()
        };
        let emitted = emit_module(&m, &opts).expect("emit native LLVM IR");
        let ll = dir.0.join(format!("{label}.ll"));
        let bin = dir.0.join(format!("bin_{label}"));
        fs::write(&ll, &emitted.llvm_ir).expect("write ll");
        let mut cmd = Command::new("clang");
        cmd.arg(if san { "-O0" } else { "-O3" });
        if san {
            // Windows MSVC CI's clang has no linkable/runnable ASan+UBSan
            // runtime (LNK1181 / STATUS_ENTRYPOINT_NOT_FOUND); keep the -O0
            // parity run uninstrumented on Windows.
            cmd.args(["-g"]);
            #[cfg(not(target_os = "windows"))]
            cmd.args(["-fsanitize=address,undefined"]);
        }
        let rt_c = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../runtime/slime-rt-c");
        cmd.arg(&ll).arg(&hc).arg("-I").arg(&rt_c).arg("-o").arg(&bin);
        let comp = cmd.output().expect("clang compile");
        assert!(comp.status.success(), "clang {label} failed:\n{}\nIR:\n{}", String::from_utf8_lossy(&comp.stderr), emitted.llvm_ir);
        let run = Command::new(&bin).output().expect("run native");
        assert!(run.status.success(), "native {label} failed:\n{}", String::from_utf8_lossy(&run.stderr));
        assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "2423");
    }

    // 3. Freestanding wasm32 executed via node WebAssembly.
    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O2,
        trap_mode: TrapMode::TrapCode,
        wasm_exports: vec!["run_t10".into()],
        ..CodegenOptions::default()
    };
    let w_em = emit_module(&m, &w_opts).expect("emit wasm32 IR");
    let w_ll = dir.0.join("t10.ll");
    let w_obj = dir.0.join("t10.o");
    let w_wasm = dir.0.join("t10.wasm");
    fs::write(&w_ll, &w_em.llvm_ir).expect("write wasm ll");
    let llc = Command::new("clang")
        .args(["--target=wasm32-unknown-unknown", "-O2", "-c", "-x", "ir"])
        .arg(&w_ll)
        .arg("-o")
        .arg(&w_obj)
        .output()
        .expect("clang wasm32");
    assert!(llc.status.success(), "clang wasm32 failed:\n{}", String::from_utf8_lossy(&llc.stderr));
    let lld = Command::new("clang")
        .args(["--target=wasm32-unknown-unknown", "-nostdlib", "-Wl,--no-entry", "-Wl,--export=run_t10", "-Wl,--strip-all"])
        .arg(&w_obj)
        .arg("-o")
        .arg(&w_wasm)
        .output()
        .expect("wasm link");
    assert!(lld.status.success(), "wasm link failed:\n{}", String::from_utf8_lossy(&lld.stderr));
    let js = format!(
        "const fs=require('fs');const b=fs.readFileSync({});WebAssembly.instantiate(b,{{}}).then(({{instance}})=>{{const r=instance.exports.run_t10();console.log(r.toString());if(r!==2423n)process.exit(1);}});",
        serde_json_quote(&w_wasm.display().to_string())
    );
    let node = Command::new("node").args(["-e", &js]).output().expect("node wasm");
    assert!(node.status.success(), "node wasm failed:\n{}", String::from_utf8_lossy(&node.stderr));
    assert_eq!(String::from_utf8_lossy(&node.stdout).trim(), "2423");

    // 4. tree_shake preserves reachable vtables, drop_fn, and shared/fat structs.
    let (shaken, _) = tree_shake(&m, &m.entry_points);
    verify_module(&shaken).expect("verify shaken T10");
    assert!(!shaken.shared_structs.is_empty());
    assert!(!shaken.fat_ptr_structs.is_empty());
    assert_eq!(shaken.vtables.len(), 4);

    // 5. packages/order_policy --target web --lib --release remains exactly 734 B raw.
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let slime_bin = std::env::var_os("SLIME_BIN").map(PathBuf::from)
        .unwrap_or_else(|| root.join("target/release").join(format!("slime{}", std::env::consts::EXE_SUFFIX)));
    if slime_bin.exists() {
        let pkg = dir.0.join("order_policy");
        fs::create_dir_all(pkg.join("src")).expect("mkdir pkg");
        fs::copy(root.join("packages/order_policy/slime.toml"), pkg.join("slime.toml")).expect("cp toml");
        fs::copy(root.join("packages/order_policy/src/lib.slime"), pkg.join("src/lib.slime")).expect("cp lib");
        let out_dir = dir.0.join("op_out");
        let b = Command::new(slime_bin)
            .args(["build"])
            .arg(&pkg)
            .args(["--target", "web", "--lib", "--release", "--out"])
            .arg(&out_dir)
            .output()
            .expect("build order_policy");
        assert!(b.status.success(), "order_policy failed:\n{}", String::from_utf8_lossy(&b.stderr));
        let wb = fs::read(out_dir.join("order_policy.wasm")).expect("read wasm");
        assert_eq!(wb.len(), 734, "order_policy.wasm grew from 734 B");
    }
}

fn serde_json_quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

#[test]
fn t10_rejects_shared_and_box_dyn_in_no_alloc_and_gpu_and_catches_double_drop() {
    let mut m = build_t10_module();
    let shared_sid = *m.shared_structs.keys().next().expect("shared struct");
    let sh_new_id = m.func_by_name("sh_new").expect("sh_new").id;
    let payload_sid = slime_mir::StructId(0);
    let mut na = Function::new("bad_no_alloc", Type::Struct(shared_sid), sp());
    na.is_no_alloc = true;
    let p = na.add_param("p", Type::Struct(payload_sid), false, sp());
    let out = na.add_local("o", Type::Struct(shared_sid), false, sp());
    let b0 = na.add_block();
    let b1 = na.add_block();
    na.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(sh_new_id),
        args: vec![Operand::copy_local(p)],
        dst: Some(Place::local(out)),
        next: b1,
        span: sp(),
    });
    na.block_mut(b1).set_term(Terminator::Return { value: Operand::move_local(out), span: sp() });
    m.add_function(na);
    assert!(check_no_alloc(&m).is_err(), "@no_alloc must reject SharedNew");

    let mut gm = build_t10_module();
    let mut gf = Function::new("bad_gpu", Type::Unit, sp());
    gf.gpu_stage = Some(GpuStage::Compute);
    gf.add_param("s", Type::Struct(shared_sid), false, sp());
    let gb = gf.add_block();
    gf.block_mut(gb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
    gm.add_function(gf);
    assert!(check_gpu(&gm).is_err(), "@gpu must reject Shared<T>");

    // Double-drop must trap deterministically with StaleHandle on VM.
    let mut dm = build_t10_module();
    let sh_drop_id = dm.func_by_name("sh_drop").expect("sh_drop").id;
    let mut dd = Function::new("double_drop", Type::Unit, sp());
    let p = dd.add_param("p", Type::Struct(payload_sid), false, sp());
    let s = dd.add_local("s", Type::Struct(shared_sid), false, sp());
    let d0 = dd.add_block();
    let d1 = dd.add_block();
    let d2 = dd.add_block();
    let d3 = dd.add_block();
    dd.block_mut(d0).set_term(Terminator::Call { callee: Operand::FuncRef(sh_new_id), args: vec![Operand::copy_local(p)], dst: Some(Place::local(s)), next: d1, span: sp() });
    dd.block_mut(d1).set_term(Terminator::Call { callee: Operand::FuncRef(sh_drop_id), args: vec![Operand::copy_local(s)], dst: None, next: d2, span: sp() });
    dd.block_mut(d2).set_term(Terminator::Call { callee: Operand::FuncRef(sh_drop_id), args: vec![Operand::copy_local(s)], dst: None, next: d3, span: sp() });
    dd.block_mut(d3).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
    dm.add_function(dd);
    let mut vm = Vm::new(&dm);
    let err = vm.call_by_name("double_drop", vec![Value::Struct { id: payload_sid, fields: vec![Value::I64(1), Value::I64(2)] }]).expect_err("must trap");
    assert!(matches!(err, VmError::Trap { code: TrapCode::StaleHandle, .. }));
}
