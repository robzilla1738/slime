//! Independent blind adversarial review tests for C03 (`slime-vm`).

use slime_mir::{
    verify_all, ConstValue, FieldDef, Function, Module, Operand, Place, Rvalue, Span, Statement,
    StructDef, StructId, Terminator, TrapCode, Type,
};
use slime_vm::{Vm, VmError};

fn sp() -> Span {
    Span::synthetic()
}

fn alloc_module(elem_ty: Type, count_val: u32) -> Module {
    let mut m = Module::new("c03_rev_vm_alloc");
    let mut f = Function::new("do_alloc", Type::Unit, sp());
    f.is_pub = true;
    let dst = f.add_local(
        "p",
        Type::Ref {
            mutable: true,
            inner: Box::new(elem_ty.clone()),
        },
        false,
        sp(),
    );
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(dst),
        rvalue: Rvalue::Alloc {
            ty: elem_ty,
            count: Operand::Const(ConstValue::U32(count_val)),
        },
        span: sp(),
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(),
    });
    let fid = m.add_function(f);
    m.entry_points.push(fid);
    m
}

#[test]
fn blind_snapshot_restore_preserves_active_memory_budget() {
    let mut m = alloc_module(Type::U64, 16); // 128 bytes
    let mut noop = Function::new("noop", Type::Unit, sp());
    noop.is_pub = true;
    let nbb = noop.add_block();
    noop.entry_block = nbb;
    noop.block_mut(nbb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(),
    });
    m.add_function(noop);
    verify_all(&mut m).expect("verify");

    let mut vm = Vm::new(&m);
    let _tok = vm.enter_memory_scope(64);
    assert_eq!(vm.memory_budget_stats().limit_bytes, 64);

    let err_before = vm
        .call_by_name("do_alloc", vec![])
        .expect_err("must trap OOM before snap");
    assert!(
        matches!(err_before, VmError::Trap { code: TrapCode::OutOfMemory, .. }),
        "expected OOM before snapshot, got {err_before:?}"
    );

    let snap = vm.capture_exec_snapshot(false, 0).expect("capture snapshot");
    let mut restored = Vm::restore_exec_snapshot(&m, snap).expect("restore snapshot");
    assert_eq!(
        restored.memory_budget_stats().limit_bytes,
        64,
        "restored VM lost active memory_budget limit! stats={:?}",
        restored.memory_budget_stats()
    );
    let err_after = restored
        .call_by_name("do_alloc", vec![])
        .expect_err("restored VM must still enforce 64 B memory budget");
    assert!(
        matches!(err_after, VmError::Trap { code: TrapCode::OutOfMemory, .. }),
        "expected OOM after snapshot restore, got {err_after:?}"
    );
}

#[test]
fn blind_failed_table_new_releases_budget() {
    let mut m = Module::new("c03_rev_vm_tbl_fail");
    let e_u64 = m.add_table_type("u64_tbl", Type::U64);
    let tid = m.add_table("tbl", e_u64);
    let mut f = Function::new("big_tbl", Type::Unit, sp());
    f.is_pub = true;
    let dst = f.add_local("t", Type::Table(e_u64), false, sp());
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(dst),
        rvalue: Rvalue::TableNew {
            table_id: tid,
            capacity: Operand::Const(ConstValue::U32(u32::MAX)),
        },
        span: sp(),
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(),
    });
    let fid = m.add_function(f);
    m.entry_points.push(fid);
    verify_all(&mut m).expect("verify");

    let mut vm = Vm::new(&m);
    let _tok = vm.enter_memory_scope(u64::MAX / 2);
    let err = slime_test_allocator::fail_reservation::<u64, _>(u32::MAX as usize, || {
        vm.call_by_name("big_tbl", vec![])
    })
    .expect_err("u32::MAX table must trap OOM");
    assert!(
        matches!(err, VmError::Trap { code: TrapCode::OutOfMemory, .. }),
        "expected OOM, got {err:?}"
    );
    let stats = vm.memory_budget_stats();
    assert!(
        stats.peak_bytes >= u64::from(u32::MAX) * 8,
        "table was never charged: {stats:?}"
    );
    assert_eq!(
        stats.used_bytes,
        0,
        "failed TableNew leaked charged bytes into memory_budget"
    );
    assert_eq!(
        vm.reserved_bytes(),
        0,
        "failed TableNew leaked charged bytes into reserved_bytes"
    );
}

#[test]
fn blind_nested_struct_array_and_1tib_guard() {
    let mut m = Module::new("c03_rev_vm_nested");
    let big_arr = Type::Array(Box::new(Type::U32), 1024); // 4096 B
    let sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "Big".into(),
        fields: vec![FieldDef {
            name: "buf".into(),
            ty: big_arr.clone(),
            span: sp(),
            default_value: None,
        }],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let mut f = Function::new("alloc_big", Type::Unit, sp());
    f.is_pub = true;
    let p = f.add_local(
        "p",
        Type::Ref {
            mutable: true,
            inner: Box::new(Type::Struct(sid)),
        },
        false,
        sp(),
    );
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(p),
        rvalue: Rvalue::Alloc {
            ty: Type::Struct(sid),
            count: Operand::Const(ConstValue::U32(1)),
        },
        span: sp(),
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(),
    });
    let fid = m.add_function(f);
    m.entry_points.push(fid);
    verify_all(&mut m).expect("verify");

    let mut vm = Vm::new(&m);
    let _tok = vm.enter_memory_scope(1024);
    let err = vm
        .call_by_name("alloc_big", vec![])
        .expect_err("4096 B struct must exceed 1024 B scope");
    assert!(matches!(err, VmError::Trap { code: TrapCode::OutOfMemory, .. }));

    // > 1 TiB allocation on unlimited VM must trap OOM, not abort or OOM-kill.
    let mut m3 = Module::new("c03_rev_vm_1tib");
    let huge = Type::Array(Box::new(Type::U32), 1 << 28); // 1 GiB
    let s3 = m3.add_struct(StructDef {
        id: StructId(0),
        name: "Huge".into(),
        fields: vec![FieldDef {
            name: "a".into(),
            ty: huge,
            span: sp(),
            default_value: None,
        }],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let mut f3 = Function::new("alloc_1tib", Type::Unit, sp());
    f3.is_pub = true;
    let p3 = f3.add_local(
        "p",
        Type::Ref {
            mutable: true,
            inner: Box::new(Type::Struct(s3)),
        },
        false,
        sp(),
    );
    let z = f3.add_local("z", Type::U32, false, sp());
    let bb3 = f3.add_block();
    f3.entry_block = bb3;
    f3.block_mut(bb3).push(Statement::Assign {
        place: Place::local(z),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(2048))), // 2 TiB
        span: sp(),
    });
    f3.block_mut(bb3).push(Statement::Assign {
        place: Place::local(p3),
        rvalue: Rvalue::Alloc {
            ty: Type::Struct(s3),
            count: Operand::copy_local(z),
        },
        span: sp(),
    });
    f3.block_mut(bb3).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(),
    });
    m3.add_function(f3);
    let mut vm3 = Vm::new(&m3);
    assert!(matches!(
        vm3.call_by_name("alloc_1tib", vec![]).expect_err("> 1 TiB must trap"),
        VmError::Trap { code: TrapCode::OutOfMemory, .. }
    ));
}

#[test]
fn blind_stale_scope_token_double_leave_must_not_clobber_new_scope() {
    let m = alloc_module(Type::U32, 20);
    let mut vm = Vm::new(&m);
    let outer = vm.enter_memory_scope(100);
    let inner = vm.enter_memory_scope(1000);
    assert_eq!(vm.memory_budget_stats().limit_bytes, 100);
    assert!(vm.try_alloc_bytes(60, sp()).is_ok());
    assert!(vm.try_alloc_bytes(50, sp()).is_err());
    vm.leave_memory_scope(inner);
    assert_eq!(vm.memory_budget_stats().limit_bytes, 100);
    assert_eq!(vm.reserved_bytes(), 60);
    let unrelated = vm.enter_memory_scope(20);
    assert_eq!(vm.memory_budget_stats().limit_bytes, 80);
    vm.leave_memory_scope(inner);
    assert_eq!(
        vm.memory_budget_stats().limit_bytes,
        80,
        "stale double-leave overwrote unrelated active scope!"
    );
    vm.leave_memory_scope(unrelated);
    vm.leave_memory_scope(outer);
}
