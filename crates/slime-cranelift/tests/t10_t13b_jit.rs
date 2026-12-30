//! T10 + T13b Cranelift JIT (`--jit-verify`) parity tests against `slime-vm`:
//! - `Shared<T>` atomic refcount/clone/get/drop + `StaleHandle` double-drop trap
//! - borrowed `dyn Shape` (zero allocs) + owned `Box<dyn Shape>` drop glue
//! - stored `Fn` / `FnMut` / `FnOnce` (auto-drop + post-consume `StaleHandle` trap)
//! - Single `slime_mir::Module` executing `extern "c"` `libz::crc32`,
//!   `libsqlite3::sqlite3_libversion_number`, `sqlite3_open`, and `sqlite3_close`
//!   across `LiveSession` (`DynamicLib` `dlopen`/`dlsym`) and `slime_vm::Vm`
//!   (`ExternCRegistry`), tagging `MutPtr` calls `boundary_tainted`.

use slime_cranelift::{CraneliftError, JitOptions, LiveSession, VerifyMode};
use slime_mir::{
    verify_module, BinOp, CastKind, ConstValue, FatPtrDef, FieldDef,
    Function, GlobalDef, MirIntrinsic, Module, Operand, Place, Rvalue, Span, Statement, StructDef,
    Terminator, TrapCode, Type, VtableDef,
};
#[cfg(unix)]
use slime_mir::{AggregateKind, ExternFnDef};
#[cfg(unix)]
use slime_vm::ffi::FfiFidelity;
use slime_vm::{Value, Vm, VmError};

fn sp() -> Span {
    Span::new(0, 0, 1)
}

#[cfg(unix)]
fn ieee_crc32(bytes: &[u8]) -> u64 {
    let mut crc: u32 = 0xffff_ffff;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
        }
    }
    u64::from(!crc)
}

#[test]
fn t10_cranelift_jit_verify_matches_vm_for_shared_dyn_and_closures() {
    let mut m = Module::new("t10_jit");
    let g_drops = m.add_global(GlobalDef {
        id: slime_mir::GlobalId(0),
        name: "drops".into(),
        ty: Type::U64,
        init: ConstValue::U64(0),
        is_param: false,
        is_mut: true,
        span: sp(),
    });
    let sh_sid = m.add_struct(StructDef {
        id: slime_mir::StructId(0),
        name: "SharedU64".into(),
        fields: vec![FieldDef { name: "ptr".into(), ty: Type::U64, span: sp(), default_value: None }],
        is_copy: false,
        is_world: false,
        span: sp(),
    });
    m.shared_structs.insert(sh_sid, Type::U64);
    let box_sid = m.add_struct(StructDef {
        id: slime_mir::StructId(0),
        name: "BoxFn".into(),
        fields: vec![
            FieldDef { name: "data".into(), ty: Type::U64, span: sp(), default_value: None },
            FieldDef { name: "vtable".into(), ty: Type::U64, span: sp(), default_value: None },
        ],
        is_copy: false,
        is_world: false,
        span: sp(),
    });
    m.fat_ptr_structs.insert(box_sid, FatPtrDef { owned: true });

    let drop_u64 = {
        let mut f = Function::new("drop_u64", Type::Unit, sp());
        f.add_param("v", Type::U64, false, sp());
        let g = f.add_local("g", Type::U64, false, sp());
        let n = f.add_local("n", Type::U64, false, sp());
        let bb = f.add_block();
        f.block_mut(bb).push(Statement::Assign { place: Place::local(g), rvalue: Rvalue::ReadGlobal(g_drops), span: sp() });
        f.block_mut(bb).push(Statement::Assign { place: Place::local(n), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(g), rhs: Operand::Const(ConstValue::U64(1)) }, span: sp() });
        f.block_mut(bb).push(Statement::WriteGlobal { global: g_drops, value: Operand::copy_local(n), span: sp() });
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    };
    let drop_env_ref = {
        let mut f = Function::new("drop_env_ref", Type::Unit, sp());
        f.add_param("e", Type::Ref { mutable: false, inner: Box::new(Type::I64) }, false, sp());
        let g = f.add_local("g", Type::U64, false, sp());
        let n = f.add_local("n", Type::U64, false, sp());
        let bb = f.add_block();
        f.block_mut(bb).push(Statement::Assign { place: Place::local(g), rvalue: Rvalue::ReadGlobal(g_drops), span: sp() });
        f.block_mut(bb).push(Statement::Assign { place: Place::local(n), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(g), rhs: Operand::Const(ConstValue::U64(10)) }, span: sp() });
        f.block_mut(bb).push(Statement::WriteGlobal { global: g_drops, value: Operand::copy_local(n), span: sp() });
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    };
    let fn_mut = {
        let mut f = Function::new("fn_mut", Type::I32, sp());
        let e = f.add_param("e", Type::Ref { mutable: true, inner: Box::new(Type::I64) }, true, sp());
        let x = f.add_param("x", Type::I32, false, sp());
        let cur = f.add_local("cur", Type::I64, false, sp());
        let x64 = f.add_local("x64", Type::I64, false, sp());
        let nxt = f.add_local("nxt", Type::I64, false, sp());
        let out = f.add_local("out", Type::I32, false, sp());
        let bb = f.add_block();
        f.block_mut(bb).push(Statement::Assign { place: Place::local(cur), rvalue: Rvalue::Use(Operand::Copy(Place::local(e).deref())), span: sp() });
        f.block_mut(bb).push(Statement::Assign { place: Place::local(x64), rvalue: Rvalue::Cast { kind: CastKind::I32ToI64, operand: Operand::copy_local(x) }, span: sp() });
        f.block_mut(bb).push(Statement::Assign { place: Place::local(nxt), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(cur), rhs: Operand::copy_local(x64) }, span: sp() });
        f.block_mut(bb).push(Statement::Assign { place: Place::local(e).deref(), rvalue: Rvalue::Use(Operand::copy_local(nxt)), span: sp() });
        f.block_mut(bb).push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Cast { kind: CastKind::I64ToI32Trunc, operand: Operand::copy_local(nxt) }, span: sp() });
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp() });
        m.add_function(f)
    };
    let vt = m.add_vtable(VtableDef {
        id: slime_mir::VtableId(0),
        concrete_ty: Type::I64,
        drop_fn: Some(drop_env_ref),
        methods: vec![fn_mut],
    });
    let add_intr = |m: &mut Module, name: &str, params: Vec<(&str, Type)>, ret: Type, intr: MirIntrinsic| {
        let mut f = Function::new(name, ret, sp());
        for (pn, pt) in params {
            f.add_param(pn, pt, false, sp());
        }
        f.intrinsic = Some(intr);
        m.add_function(f)
    };
    let sh_new = add_intr(&mut m, "sh_new", vec![("v", Type::U64)], Type::Struct(sh_sid), MirIntrinsic::SharedNew { inner_ty: Type::U64, shared_struct: sh_sid });
    let sh_clone = add_intr(&mut m, "sh_clone", vec![("s", Type::Struct(sh_sid))], Type::Struct(sh_sid), MirIntrinsic::SharedClone { shared_struct: sh_sid });
    let sh_get = add_intr(&mut m, "sh_get", vec![("s", Type::Struct(sh_sid))], Type::U64, MirIntrinsic::SharedGet { inner_ty: Type::U64, shared_struct: sh_sid });
    let sh_rc = add_intr(&mut m, "sh_rc", vec![("s", Type::Struct(sh_sid))], Type::U64, MirIntrinsic::SharedRefCount { shared_struct: sh_sid });
    let sh_drop = add_intr(&mut m, "sh_drop", vec![("s", Type::Struct(sh_sid))], Type::Unit, MirIntrinsic::SharedDrop { inner_ty: Type::U64, shared_struct: sh_sid, drop_fn: Some(drop_u64) });
    let mk_fn = add_intr(&mut m, "mk_fn", vec![("e", Type::I64)], Type::Struct(box_sid), MirIntrinsic::FatPtrMake { fat_struct: box_sid, vtable: vt, data_ty: Type::I64, owned: true });
    let call_fn = add_intr(&mut m, "call_fn", vec![("b", Type::Struct(box_sid)), ("x", Type::I32)], Type::I32, MirIntrinsic::FatPtrCall { fat_struct: box_sid, method_index: 0, consumes: false });
    let call_once = add_intr(&mut m, "call_once", vec![("b", Type::Struct(box_sid)), ("x", Type::I32)], Type::I32, MirIntrinsic::FatPtrCall { fat_struct: box_sid, method_index: 0, consumes: true });

    let run = {
        let mut f = Function::new("run_jit_t10", Type::U64, sp());
        f.is_pub = true;
        let s1 = f.add_local("s1", Type::Struct(sh_sid), false, sp());
        let s2 = f.add_local("s2", Type::Struct(sh_sid), false, sp());
        let rc2 = f.add_local("rc2", Type::U64, false, sp());
        let v = f.add_local("v", Type::U64, false, sp());
        let bf = f.add_local("bf", Type::Struct(box_sid), false, sp());
        let r1 = f.add_local("r1", Type::I32, false, sp());
        let r2 = f.add_local("r2", Type::I32, false, sp());
        let d = f.add_local("d", Type::U64, false, sp());
        let acc = f.add_local("acc", Type::U64, false, sp());
        let tu = f.add_local("tu", Type::U32, false, sp());
        let t = f.add_local("t", Type::U64, false, sp());
        let blks: Vec<_> = (0..10).map(|_| f.add_block()).collect();
        f.block_mut(blks[0]).push(Statement::WriteGlobal { global: g_drops, value: Operand::Const(ConstValue::U64(0)), span: sp() });
        f.block_mut(blks[0]).set_term(Terminator::Call { callee: Operand::FuncRef(sh_new), args: vec![Operand::Const(ConstValue::U64(40))], dst: Some(Place::local(s1)), next: blks[1], span: sp() });
        f.block_mut(blks[1]).set_term(Terminator::Call { callee: Operand::FuncRef(sh_clone), args: vec![Operand::copy_local(s1)], dst: Some(Place::local(s2)), next: blks[2], span: sp() });
        f.block_mut(blks[2]).set_term(Terminator::Call { callee: Operand::FuncRef(sh_rc), args: vec![Operand::copy_local(s2)], dst: Some(Place::local(rc2)), next: blks[3], span: sp() });
        f.block_mut(blks[3]).set_term(Terminator::Call { callee: Operand::FuncRef(sh_get), args: vec![Operand::copy_local(s2)], dst: Some(Place::local(v)), next: blks[4], span: sp() });
        f.block_mut(blks[4]).set_term(Terminator::Call { callee: Operand::FuncRef(sh_drop), args: vec![Operand::move_local(s2)], dst: None, next: blks[5], span: sp() });
        f.block_mut(blks[5]).set_term(Terminator::Call { callee: Operand::FuncRef(sh_drop), args: vec![Operand::move_local(s1)], dst: None, next: blks[6], span: sp() });
        f.block_mut(blks[6]).set_term(Terminator::Call { callee: Operand::FuncRef(mk_fn), args: vec![Operand::Const(ConstValue::I64(10))], dst: Some(Place::local(bf)), next: blks[7], span: sp() });
        f.block_mut(blks[7]).set_term(Terminator::Call { callee: Operand::FuncRef(call_fn), args: vec![Operand::copy_local(bf), Operand::Const(ConstValue::I32(5))], dst: Some(Place::local(r1)), next: blks[8], span: sp() });
        f.block_mut(blks[8]).set_term(Terminator::Call { callee: Operand::FuncRef(call_once), args: vec![Operand::move_local(bf), Operand::Const(ConstValue::I32(7))], dst: Some(Place::local(r2)), next: blks[9], span: sp() });
        let blk = f.block_mut(blks[9]);
        blk.push(Statement::Assign { place: Place::local(d), rvalue: Rvalue::ReadGlobal(g_drops), span: sp() });
        blk.push(Statement::Assign { place: Place::local(acc), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(v), rhs: Operand::copy_local(rc2) }, span: sp() });
        blk.push(Statement::Assign { place: Place::local(tu), rvalue: Rvalue::Cast { kind: CastKind::I32ToU32Wrap, operand: Operand::copy_local(r1) }, span: sp() });
        blk.push(Statement::Assign { place: Place::local(t), rvalue: Rvalue::Cast { kind: CastKind::U32ToU64, operand: Operand::copy_local(tu) }, span: sp() });
        blk.push(Statement::Assign { place: Place::local(acc), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(acc), rhs: Operand::copy_local(t) }, span: sp() });
        blk.push(Statement::Assign { place: Place::local(tu), rvalue: Rvalue::Cast { kind: CastKind::I32ToU32Wrap, operand: Operand::copy_local(r2) }, span: sp() });
        blk.push(Statement::Assign { place: Place::local(t), rvalue: Rvalue::Cast { kind: CastKind::U32ToU64, operand: Operand::copy_local(tu) }, span: sp() });
        blk.push(Statement::Assign { place: Place::local(acc), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(acc), rhs: Operand::copy_local(t) }, span: sp() });
        blk.push(Statement::Assign { place: Place::local(acc), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(acc), rhs: Operand::copy_local(d) }, span: sp() });
        blk.set_term(Terminator::Return { value: Operand::copy_local(acc), span: sp() });
        m.add_function(f)
    };
    let uaf = {
        let mut f = Function::new("post_consume_uaf", Type::I32, sp());
        f.is_pub = true;
        let bf = f.add_local("bf", Type::Struct(box_sid), false, sp());
        let r1 = f.add_local("r1", Type::I32, false, sp());
        let r2 = f.add_local("r2", Type::I32, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();
        let b3 = f.add_block();
        f.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(mk_fn), args: vec![Operand::Const(ConstValue::I64(1))], dst: Some(Place::local(bf)), next: b1, span: sp() });
        f.block_mut(b1).set_term(Terminator::Call { callee: Operand::FuncRef(call_once), args: vec![Operand::copy_local(bf), Operand::Const(ConstValue::I32(2))], dst: Some(Place::local(r1)), next: b2, span: sp() });
        f.block_mut(b2).set_term(Terminator::Call { callee: Operand::FuncRef(call_fn), args: vec![Operand::copy_local(bf), Operand::Const(ConstValue::I32(3))], dst: Some(Place::local(r2)), next: b3, span: sp() });
        f.block_mut(b3).set_term(Terminator::Return { value: Operand::copy_local(r2), span: sp() });
        m.add_function(f)
    };
    m.entry_points = vec![run, uaf];
    verify_module(&m).expect("verify");

    // 40 + 2 + 15 + 22 + 11 = 90
    let mut vm = Vm::new(&m);
    assert_eq!(vm.call_by_name("run_jit_t10", vec![]).expect("vm"), Value::U64(90));
    assert_eq!(vm.alloc_count, vm.free_count);
    assert!(matches!(
        vm.call_by_name("post_consume_uaf", vec![]),
        Err(VmError::Trap { code: TrapCode::StaleHandle, .. })
    ));

    let mut jit = LiveSession::new(
        m,
        JitOptions {
            verify_mode: VerifyMode::Structural,
            verify_memory: true,
            ..JitOptions::default()
        },
    )
    .expect("compile jit");
    assert_eq!(jit.call_by_name("run_jit_t10", vec![]).expect("jit"), Value::U64(90));
    assert_eq!(jit.alloc_count(), jit.free_count());
    assert!(matches!(
        jit.call_by_name("post_consume_uaf", vec![]),
        Err(CraneliftError::Trap { code: TrapCode::StaleHandle, .. })
    ));
}

#[test]
fn t10_jit_verify_small_i32_and_bool_box_dyn_and_ref_shared_drop() {
    let mut m = Module::new("t10_small_payloads");
    let g_drops = m.add_global(GlobalDef {
        id: slime_mir::GlobalId(0),
        name: "drops".into(),
        ty: Type::U64,
        init: ConstValue::U64(0),
        is_param: false,
        is_mut: true,
        span: sp(),
    });
    let sh_sid = m.add_struct(StructDef {
        id: slime_mir::StructId(0),
        name: "SharedI32".into(),
        fields: vec![FieldDef { name: "ptr".into(), ty: Type::U64, span: sp(), default_value: None }],
        is_copy: false,
        is_world: false,
        span: sp(),
    });
    m.shared_structs.insert(sh_sid, Type::I32);
    let box_sid = m.add_struct(StructDef {
        id: slime_mir::StructId(0),
        name: "BoxSmall".into(),
        fields: vec![
            FieldDef { name: "data".into(), ty: Type::U64, span: sp(), default_value: None },
            FieldDef { name: "vtable".into(), ty: Type::U64, span: sp(), default_value: None },
        ],
        is_copy: false,
        is_world: false,
        span: sp(),
    });
    m.fat_ptr_structs.insert(box_sid, FatPtrDef { owned: true });

    let bump = |m: &mut Module, name: &str, pty: Type, inc: u64| {
        let mut f = Function::new(name, Type::Unit, sp());
        f.add_param("x", pty, false, sp());
        let g = f.add_local("g", Type::U64, false, sp());
        let n = f.add_local("n", Type::U64, false, sp());
        let bb = f.add_block();
        f.block_mut(bb).push(Statement::Assign { place: Place::local(g), rvalue: Rvalue::ReadGlobal(g_drops), span: sp() });
        f.block_mut(bb).push(Statement::Assign { place: Place::local(n), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(g), rhs: Operand::Const(ConstValue::U64(inc)) }, span: sp() });
        f.block_mut(bb).push(Statement::WriteGlobal { global: g_drops, value: Operand::copy_local(n), span: sp() });
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        m.add_function(f)
    };
    let drop_sh_ref = bump(&mut m, "drop_sh_ref", Type::Ref { mutable: false, inner: Box::new(Type::I32) }, 1);
    let drop_i32 = bump(&mut m, "drop_i32", Type::I32, 10);
    let drop_bool = bump(&mut m, "drop_bool", Type::Bool, 100);

    let eval_i32 = {
        let mut f = Function::new("eval_i32", Type::I32, sp());
        let x = f.add_param("x", Type::I32, false, sp());
        let r = f.add_local("r", Type::I32, false, sp());
        let bb = f.add_block();
        f.block_mut(bb).push(Statement::Assign { place: Place::local(r), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(x), rhs: Operand::Const(ConstValue::I32(2)) }, span: sp() });
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(r), span: sp() });
        m.add_function(f)
    };
    let eval_bool = {
        let mut f = Function::new("eval_bool", Type::I32, sp());
        let b = f.add_param("b", Type::Bool, false, sp());
        let bb = f.add_block();
        let bt = f.add_block();
        let bf = f.add_block();
        f.block_mut(bb).set_term(Terminator::Branch { cond: Operand::copy_local(b), then_block: bt, else_block: bf, span: sp() });
        f.block_mut(bt).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(7)), span: sp() });
        f.block_mut(bf).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(3)), span: sp() });
        m.add_function(f)
    };
    let vt_i32 = m.add_vtable(VtableDef { id: slime_mir::VtableId(0), concrete_ty: Type::I32, drop_fn: Some(drop_i32), methods: vec![eval_i32] });
    let vt_bool = m.add_vtable(VtableDef { id: slime_mir::VtableId(0), concrete_ty: Type::Bool, drop_fn: Some(drop_bool), methods: vec![eval_bool] });

    let add_intr = |m: &mut Module, name: &str, params: Vec<(&str, Type)>, ret: Type, intr: MirIntrinsic| {
        let mut f = Function::new(name, ret, sp());
        for (pn, pt) in params {
            f.add_param(pn, pt, false, sp());
        }
        f.intrinsic = Some(intr);
        m.add_function(f)
    };
    let sh_new = add_intr(&mut m, "sh_new", vec![("v", Type::I32)], Type::Struct(sh_sid), MirIntrinsic::SharedNew { inner_ty: Type::I32, shared_struct: sh_sid });
    let sh_drop = add_intr(&mut m, "sh_drop", vec![("s", Type::Struct(sh_sid))], Type::Unit, MirIntrinsic::SharedDrop { inner_ty: Type::I32, shared_struct: sh_sid, drop_fn: Some(drop_sh_ref) });
    let mk_i32 = add_intr(&mut m, "mk_i32", vec![("v", Type::I32)], Type::Struct(box_sid), MirIntrinsic::FatPtrMake { fat_struct: box_sid, vtable: vt_i32, data_ty: Type::I32, owned: true });
    let mk_bool = add_intr(&mut m, "mk_bool", vec![("v", Type::Bool)], Type::Struct(box_sid), MirIntrinsic::FatPtrMake { fat_struct: box_sid, vtable: vt_bool, data_ty: Type::Bool, owned: true });
    let call_once = add_intr(&mut m, "call_once", vec![("b", Type::Struct(box_sid))], Type::I32, MirIntrinsic::FatPtrCall { fat_struct: box_sid, method_index: 0, consumes: true });

    let run = {
        let mut f = Function::new("run_small", Type::U64, sp());
        f.is_pub = true;
        let s = f.add_local("s", Type::Struct(sh_sid), false, sp());
        let bi = f.add_local("bi", Type::Struct(box_sid), false, sp());
        let bb_obj = f.add_local("bb_obj", Type::Struct(box_sid), false, sp());
        let r1 = f.add_local("r1", Type::I32, false, sp());
        let r2 = f.add_local("r2", Type::I32, false, sp());
        let sum = f.add_local("sum", Type::I32, false, sp());
        let su = f.add_local("su", Type::U32, false, sp());
        let s64 = f.add_local("s64", Type::U64, false, sp());
        let d = f.add_local("d", Type::U64, false, sp());
        let out = f.add_local("out", Type::U64, false, sp());
        let b: Vec<_> = (0..7).map(|_| f.add_block()).collect();
        f.block_mut(b[0]).set_term(Terminator::Call { callee: Operand::FuncRef(sh_new), args: vec![Operand::Const(ConstValue::I32(5))], dst: Some(Place::local(s)), next: b[1], span: sp() });
        f.block_mut(b[1]).set_term(Terminator::Call { callee: Operand::FuncRef(sh_drop), args: vec![Operand::move_local(s)], dst: None, next: b[2], span: sp() });
        f.block_mut(b[2]).set_term(Terminator::Call { callee: Operand::FuncRef(mk_i32), args: vec![Operand::Const(ConstValue::I32(40))], dst: Some(Place::local(bi)), next: b[3], span: sp() });
        f.block_mut(b[3]).set_term(Terminator::Call { callee: Operand::FuncRef(call_once), args: vec![Operand::move_local(bi)], dst: Some(Place::local(r1)), next: b[4], span: sp() });
        f.block_mut(b[4]).set_term(Terminator::Call { callee: Operand::FuncRef(mk_bool), args: vec![Operand::Const(ConstValue::Bool(true))], dst: Some(Place::local(bb_obj)), next: b[5], span: sp() });
        f.block_mut(b[5]).set_term(Terminator::Call { callee: Operand::FuncRef(call_once), args: vec![Operand::move_local(bb_obj)], dst: Some(Place::local(r2)), next: b[6], span: sp() });
        let blk = f.block_mut(b[6]);
        blk.push(Statement::Assign { place: Place::local(sum), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(r1), rhs: Operand::copy_local(r2) }, span: sp() });
        blk.push(Statement::Assign { place: Place::local(su), rvalue: Rvalue::Cast { kind: CastKind::I32ToU32Wrap, operand: Operand::copy_local(sum) }, span: sp() });
        blk.push(Statement::Assign { place: Place::local(s64), rvalue: Rvalue::Cast { kind: CastKind::U32ToU64, operand: Operand::copy_local(su) }, span: sp() });
        blk.push(Statement::Assign { place: Place::local(d), rvalue: Rvalue::ReadGlobal(g_drops), span: sp() });
        blk.push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(s64), rhs: Operand::copy_local(d) }, span: sp() });
        blk.set_term(Terminator::Return { value: Operand::copy_local(out), span: sp() });
        m.add_function(f)
    };
    m.entry_points = vec![run];
    verify_module(&m).expect("verify small");

    // 42 + 7 + (1 + 10 + 100) = 160
    let mut vm = Vm::new(&m);
    assert_eq!(vm.call_by_name("run_small", vec![]).expect("vm"), Value::U64(160));
    assert_eq!(vm.alloc_count, vm.free_count);

    let mut jit = LiveSession::new(
        m,
        JitOptions {
            verify_mode: VerifyMode::Structural,
            verify_memory: true,
            ..JitOptions::default()
        },
    )
    .expect("compile jit");
    assert_eq!(jit.call_by_name("run_small", vec![]).expect("jit"), Value::U64(160));
    assert_eq!(jit.alloc_count(), jit.free_count());
}

#[cfg(unix)]
#[test]
fn t13b_extern_c_libz_and_sqlite3_parity_across_vm_and_cranelift() {
    let z_path = if cfg!(target_os = "macos") { "/usr/lib/libz.dylib" } else { "libz.so.1" };
    let sq_path = if cfg!(target_os = "macos") { "/usr/lib/libsqlite3.dylib" } else { "libsqlite3.so.0" };

    let mut m = Module::new("t13b_extern_c");
    let mem_str_sid = m.add_struct(StructDef {
        id: slime_mir::StructId(0),
        name: "MemStr".into(),
        fields: vec![
            FieldDef { name: "lo".into(), ty: Type::U64, span: sp(), default_value: None },
            FieldDef { name: "hi".into(), ty: Type::U32, span: sp(), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let eid_crc = m.add_extern_fn(ExternFnDef {
        id: slime_mir::ExternFnId(0),
        symbol: "crc32".into(),
        library: Some(z_path.into()),
        params: vec![Type::U64, Type::Ref { mutable: false, inner: Box::new(Type::U64) }, Type::U32],
        param_is_mut_ptr: vec![false, false, false],
        ret: Type::U64,
    });
    let eid_ver = m.add_extern_fn(ExternFnDef {
        id: slime_mir::ExternFnId(0),
        symbol: "sqlite3_libversion_number".into(),
        library: Some(sq_path.into()),
        params: vec![],
        param_is_mut_ptr: vec![],
        ret: Type::I32,
    });
    let eid_open = m.add_extern_fn(ExternFnDef {
        id: slime_mir::ExternFnId(0),
        symbol: "sqlite3_open".into(),
        library: Some(sq_path.into()),
        params: vec![
            Type::Ref { mutable: false, inner: Box::new(Type::Struct(mem_str_sid)) },
            Type::Ref { mutable: true, inner: Box::new(Type::U64) },
        ],
        param_is_mut_ptr: vec![false, true],
        ret: Type::I32,
    });
    let eid_close = m.add_extern_fn(ExternFnDef {
        id: slime_mir::ExternFnId(0),
        symbol: "sqlite3_close".into(),
        library: Some(sq_path.into()),
        params: vec![Type::U64],
        param_is_mut_ptr: vec![false],
        ret: Type::I32,
    });

    let add_ext_stub = |m: &mut Module, name: &str, params: Vec<(&str, Type)>, ret: Type, eid: slime_mir::ExternFnId| {
        let mut f = Function::new(name, ret, sp());
        for (pn, pt) in params {
            f.add_param(pn, pt, false, sp());
        }
        f.extern_c = Some(eid);
        m.add_function(f)
    };
    let f_crc = add_ext_stub(&mut m, "ext_crc32", vec![("crc", Type::U64), ("buf", Type::Ref { mutable: false, inner: Box::new(Type::U64) }), ("len", Type::U32)], Type::U64, eid_crc);
    let f_ver = add_ext_stub(&mut m, "ext_sq_ver", vec![], Type::I32, eid_ver);
    let f_open = add_ext_stub(&mut m, "ext_sq_open", vec![("path", Type::Ref { mutable: false, inner: Box::new(Type::Struct(mem_str_sid)) }), ("ppdb", Type::Ref { mutable: true, inner: Box::new(Type::U64) })], Type::I32, eid_open);
    let f_close = add_ext_stub(&mut m, "ext_sq_close", vec![("db", Type::U64)], Type::I32, eid_close);

    let test_pure = {
        let mut f = Function::new("run_pure_crc", Type::U64, sp());
        f.is_pub = true;
        let data = f.add_local("data", Type::U64, false, sp());
        let r = f.add_local("r", Type::Ref { mutable: false, inner: Box::new(Type::U64) }, false, sp());
        let crc = f.add_local("crc", Type::U64, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        f.block_mut(b0).push(Statement::Assign { place: Place::local(data), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(u64::from_le_bytes(*b"12345678")))), span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(r), rvalue: Rvalue::Borrow { mutable: false, place: Place::local(data) }, span: sp() });
        f.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(f_crc), args: vec![Operand::Const(ConstValue::U64(0)), Operand::copy_local(r), Operand::Const(ConstValue::U32(8))], dst: Some(Place::local(crc)), next: b1, span: sp() });
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(crc), span: sp() });
        m.add_function(f)
    };
    let test_ver = {
        let mut f = Function::new("run_sq_ver", Type::I32, sp());
        f.is_pub = true;
        let v = f.add_local("v", Type::I32, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        f.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(f_ver), args: vec![], dst: Some(Place::local(v)), next: b1, span: sp() });
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(v), span: sp() });
        m.add_function(f)
    };
    let test_open_close = {
        let mut f = Function::new("run_sq_open_close", Type::I32, sp());
        f.is_pub = true;
        let path = f.add_local("path", Type::Struct(mem_str_sid), false, sp());
        let db = f.add_local("db", Type::U64, true, sp());
        let rp = f.add_local("rp", Type::Ref { mutable: false, inner: Box::new(Type::Struct(mem_str_sid)) }, false, sp());
        let rd = f.add_local("rd", Type::Ref { mutable: true, inner: Box::new(Type::U64) }, false, sp());
        let rc1 = f.add_local("rc1", Type::I32, false, sp());
        let rc2 = f.add_local("rc2", Type::I32, false, sp());
        let sum = f.add_local("sum", Type::I32, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(path),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Struct(mem_str_sid),
                operands: vec![Operand::Const(ConstValue::U64(u64::from_le_bytes(*b":memory:"))), Operand::Const(ConstValue::U32(0))],
            },
            span: sp(),
        });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(db), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(rp), rvalue: Rvalue::Borrow { mutable: false, place: Place::local(path) }, span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(rd), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(db) }, span: sp() });
        f.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(f_open), args: vec![Operand::copy_local(rp), Operand::copy_local(rd)], dst: Some(Place::local(rc1)), next: b1, span: sp() });
        f.block_mut(b1).set_term(Terminator::Call { callee: Operand::FuncRef(f_close), args: vec![Operand::copy_local(db)], dst: Some(Place::local(rc2)), next: b2, span: sp() });
        f.block_mut(b2).push(Statement::Assign { place: Place::local(sum), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(rc1), rhs: Operand::copy_local(rc2) }, span: sp() });
        f.block_mut(b2).set_term(Terminator::Return { value: Operand::copy_local(sum), span: sp() });
        m.add_function(f)
    };
    m.entry_points = vec![test_pure, test_ver, test_open_close];
    verify_module(&m).expect("verify extern_c");

    let want_crc = ieee_crc32(b"12345678");

    // 1. Cranelift LiveSession live dlopen/dlsym execution.
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("compile extern_c jit");
    assert_eq!(jit.call_by_name("run_pure_crc", vec![]).expect("crc jit"), Value::U64(want_crc));
    let Value::I32(jit_ver) = jit.call_by_name("run_sq_ver", vec![]).expect("ver jit") else {
        panic!("expected i32");
    };
    assert!(jit_ver >= 3_030_000, "unexpected sqlite3 version {jit_ver}");
    assert!(!jit.is_boundary_tainted(), "pure extern \"c\" calls must stay untainted");
    assert_eq!(jit.call_by_name("run_sq_open_close", vec![]).expect("open/close jit"), Value::I32(0));
    assert!(jit.is_boundary_tainted(), "MutPtr sqlite3_open must tag boundary_tainted");

    // 2. slime-vm ExternCRegistry execution on the exact same MIR module.
    let mut vm = Vm::new(&m);
    vm.extern_c_mut().register("crc32", FfiFidelity::ValueLogged, move |_| Ok(Value::U64(want_crc)));
    vm.extern_c_mut().register("sqlite3_libversion_number", FfiFidelity::ValueLogged, move |_| Ok(Value::I32(jit_ver)));
    vm.extern_c_mut().register("sqlite3_open", FfiFidelity::BoundaryTainted, |_| Ok(Value::I32(0)));
    vm.extern_c_mut().register("sqlite3_close", FfiFidelity::ValueLogged, |_| Ok(Value::I32(0)));
    assert_eq!(vm.call_by_name("run_pure_crc", vec![]).expect("crc vm"), Value::U64(want_crc));
    assert_eq!(vm.call_by_name("run_sq_ver", vec![]).expect("ver vm"), Value::I32(jit_ver));
    assert!(!vm.is_boundary_tainted());
    assert_eq!(vm.call_by_name("run_sq_open_close", vec![]).expect("open/close vm"), Value::I32(0));
    assert!(vm.is_boundary_tainted());
}
