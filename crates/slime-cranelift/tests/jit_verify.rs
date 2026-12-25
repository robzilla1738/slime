//! Deliberate bug-injection tests for the Cranelift JIT shadow & epoch memory
//! verifier (`JitOptions::with_verify(true)` / `SLIME_JIT_VERIFY=1`).
//!
//! Every negative test executes real Cranelift-compiled machine code and real
//! host trampolines with zero `unsafe` code and zero host sanitizer dependency.

use slime_cranelift::{
    CraneliftError, JitOptions, JitVerifyError, JitVerifyErrorKind, LiveSession, VerifyMode,
    NATIVE_SLICE_LEN_OFF, NATIVE_SLICE_PTR_OFF, NATIVE_SLICE_SIZE,
};
use slime_mir::{
    BufferLayout, ConstValue, ElemTypeId, Function, GlobalDef, GlobalId, Module, Operand, Place,
    Rvalue, Span, Statement, TableDef, TableId, TableTypeDef, Terminator, Type,
};
use slime_vm::Value;

fn verify_opts() -> JitOptions {
    JitOptions {
        verify_mode: VerifyMode::Structural,
        verify_memory: true,
        ..Default::default()
    }
}

fn expect_verify_fault(res: Result<(), CraneliftError>, ctx: &str) -> JitVerifyError {
    match res {
        Err(CraneliftError::VerifyFault(err)) => *err,
        other => panic!("{ctx}: expected CraneliftError::VerifyFault, got {other:?}"),
    }
}

fn expect_val_verify_fault(res: Result<Value, CraneliftError>, ctx: &str) -> JitVerifyError {
    match res {
        Err(CraneliftError::VerifyFault(err)) => *err,
        other => panic!("{ctx}: expected CraneliftError::VerifyFault, got {other:?}"),
    }
}

fn make_slice_header(base: u64, len: u64) -> [u8; NATIVE_SLICE_SIZE as usize] {
    let mut hdr = [0u8; NATIVE_SLICE_SIZE as usize];
    let p_off = NATIVE_SLICE_PTR_OFF as usize;
    let l_off = NATIVE_SLICE_LEN_OFF as usize;
    hdr[p_off..p_off + 8].copy_from_slice(&base.to_ne_bytes());
    hdr[l_off..l_off + 8].copy_from_slice(&len.to_ne_bytes());
    hdr
}

fn make_slice_load_fn(name: &str, elem_ty: Type, span: Span) -> Function {
    let mut f = Function::new(name, elem_ty.clone(), span);
    let s = f.add_param(
        "s",
        Type::Slice {
            mutable: false,
            elem: Box::new(elem_ty),
        },
        false,
        span,
    );
    let idx = f.add_param("idx", Type::U32, false, span);
    let bb = f.add_block();
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(s).index(idx)),
        span,
    });
    f
}

fn make_slice_store_fn(name: &str, elem_ty: Type, span: Span) -> Function {
    let mut f = Function::new(name, Type::Unit, span);
    let s = f.add_param(
        "s",
        Type::Slice {
            mutable: true,
            elem: Box::new(elem_ty.clone()),
        },
        true,
        span,
    );
    let idx = f.add_param("idx", Type::U32, false, span);
    let val = f.add_param("val", elem_ty, false, span);
    let bb = f.add_block();
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(s).index(idx),
        rvalue: Rvalue::Use(Operand::copy_local(val)),
        span,
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span,
    });
    f
}

#[test]
fn off_by_one_element_and_byte_slice_oob_loads_and_stores_trap() {
    let sp = Span::new(1, 10, 20);
    let mut m = Module::new("oob_slice");
    let load_i32 = m.add_function(make_slice_load_fn("load_i32", Type::I32, sp));
    let store_i32 = m.add_function(make_slice_store_fn("store_i32", Type::I32, sp));
    let load_u8 = m.add_function(make_slice_load_fn("load_u8", Type::Bool, sp));
    let store_u8 = m.add_function(make_slice_store_fn("store_u8", Type::Bool, sp));

    let mut jit = LiveSession::new(m, verify_opts()).expect("compile");
    assert!(jit.verify_memory());

    // Element-level off-by-one: backing holds 4 i32s (16 bytes), forged header claims len=5.
    let mut backing = [0u8; 16];
    let mut ret = [0u8; 4];
    jit.with_shadow_buf(&mut backing, true, true, |s, base| {
        let mut hdr = make_slice_header(base, 5);
        s.with_shadow_buf(&mut hdr, true, false, |s, hdr_ptr| {
            // In-bounds index 3 succeeds.
            s.call_raw_verified(load_i32, &[hdr_ptr, 3], &mut ret)
                .expect("in-bounds element load");

            // Off-by-one element load at index 4 traps OutOfBounds.
            let err = expect_verify_fault(
                s.call_raw_verified(load_i32, &[hdr_ptr, 4], &mut ret),
                "off-by-one i32 load",
            );
            assert_eq!(err.kind, JitVerifyErrorKind::OutOfBounds);
            assert_eq!(err.address, base as usize + 16);
            assert_eq!(err.size, 4);
            assert_eq!(err.region_base, Some(base as usize));
            assert_eq!(err.region_len, Some(16));
            assert_eq!(err.func_name, "load_i32");
            assert_eq!(err.block_id.0, 0);
            assert_eq!(err.span, sp);

            // Off-by-one element store at index 4 traps OutOfBounds.
            let mut unit_ret = [];
            let err = expect_verify_fault(
                s.call_raw_verified(store_i32, &[hdr_ptr, 4, 99], &mut unit_ret),
                "off-by-one i32 store",
            );
            assert_eq!(err.kind, JitVerifyErrorKind::OutOfBounds);
            assert_eq!(err.address, base as usize + 16);
            assert_eq!(err.size, 4);
            assert_eq!(err.func_name, "store_i32");
        });
    });

    // Byte-level off-by-one: heap backing holds 4 bool bytes so adjacent stack
    // variables (like `byte_ret`) cannot alias `base + 4`.
    let mut byte_backing = vec![1u8, 0, 1, 0].into_boxed_slice();
    let mut byte_ret = [0u8; 1];
    jit.with_shadow_buf(&mut byte_backing, true, true, |s, base| {
        let mut hdr = make_slice_header(base, 5);
        s.with_shadow_buf(&mut hdr, true, false, |s, hdr_ptr| {
            let err = expect_verify_fault(
                s.call_raw_verified(load_u8, &[hdr_ptr, 4], &mut byte_ret),
                "off-by-one byte load",
            );
            assert_eq!(err.kind, JitVerifyErrorKind::OutOfBounds);
            assert_eq!(err.address, base as usize + 4);
            assert_eq!(err.size, 1);
            assert_eq!(err.region_len, Some(4));

            let mut unit_ret = [];
            let err = expect_verify_fault(
                s.call_raw_verified(store_u8, &[hdr_ptr, 4, 1], &mut unit_ret),
                "off-by-one byte store",
            );
            assert_eq!(err.kind, JitVerifyErrorKind::OutOfBounds);
            assert_eq!(err.address, base as usize + 4);
            assert_eq!(err.size, 1);
        });
    });
}

#[test]
fn misaligned_ref_load_and_store_trap() {
    let sp = Span::new(2, 30, 40);
    let mut m = Module::new("misaligned_ref");

    let make_load = |name: &str, ty: Type| {
        let mut f = Function::new(name, ty.clone(), sp);
        let p = f.add_param(
            "p",
            Type::Ref {
                mutable: false,
                inner: Box::new(ty),
            },
            false,
            sp,
        );
        let bb = f.add_block();
        f.block_mut(bb).set_term(Terminator::Return {
            value: Operand::Copy(Place::local(p).deref()),
            span: sp,
        });
        f
    };

    let make_store = |name: &str, ty: Type| {
        let mut f = Function::new(name, Type::Unit, sp);
        let p = f.add_param(
            "p",
            Type::Ref {
                mutable: true,
                inner: Box::new(ty.clone()),
            },
            true,
            sp,
        );
        let v = f.add_param("v", ty, false, sp);
        let bb = f.add_block();
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(p).deref(),
            rvalue: Rvalue::Use(Operand::copy_local(v)),
            span: sp,
        });
        f.block_mut(bb).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: sp,
        });
        f
    };

    let load_i32 = m.add_function(make_load("load_i32", Type::I32));
    let store_i32 = m.add_function(make_store("store_i32", Type::I32));
    let load_i64 = m.add_function(make_load("load_i64", Type::I64));

    let mut jit = LiveSession::new(m, verify_opts()).expect("compile");
    #[repr(align(8))]
    struct Aligned16([u8; 16]);
    let mut backing = Aligned16([0u8; 16]);

    jit.with_shadow_buf(&mut backing.0, true, true, |s, base| {
        let mut ret4 = [0u8; 4];
        let mut unit_ret = [];
        let mut ret8 = [0u8; 8];

        // base + 1 is strictly in bounds, but violates 4-byte alignment for i32.
        let err = expect_verify_fault(
            s.call_raw_verified(load_i32, &[base + 1], &mut ret4),
            "misaligned i32 load",
        );
        assert_eq!(err.kind, JitVerifyErrorKind::Misaligned { required_align: 4 });
        assert_eq!(err.address, base as usize + 1);
        assert_eq!(err.size, 4);
        assert_eq!(err.func_name, "load_i32");

        let err = expect_verify_fault(
            s.call_raw_verified(store_i32, &[base + 1, 7], &mut unit_ret),
            "misaligned i32 store",
        );
        assert_eq!(err.kind, JitVerifyErrorKind::Misaligned { required_align: 4 });
        assert_eq!(err.address, base as usize + 1);
        assert_eq!(err.func_name, "store_i32");

        // base + 4 is 4-byte aligned, but violates 8-byte alignment for i64.
        let err = expect_verify_fault(
            s.call_raw_verified(load_i64, &[base + 4], &mut ret8),
            "misaligned i64 load",
        );
        assert_eq!(err.kind, JitVerifyErrorKind::Misaligned { required_align: 8 });
        assert_eq!(err.address, base as usize + 4);
        assert_eq!(err.size, 8);
    });
}

#[test]
fn uninitialized_stack_and_heap_slot_reads_trap() {
    let sp = Span::new(3, 50, 60);
    let mut m = Module::new("uninit_slots");

    let mut stack_fn = Function::new("read_uninit_stack", Type::I32, sp);
    let uninit = stack_fn.add_local("uninit", Type::I32, false, sp);
    let bb = stack_fn.add_block();
    stack_fn.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(uninit),
        span: sp,
    });
    m.add_function(stack_fn);

    let mut heap_fn = Function::new("read_heap_ref", Type::I32, sp);
    let p = heap_fn.add_param(
        "p",
        Type::Ref {
            mutable: true,
            inner: Box::new(Type::I32),
        },
        true,
        sp,
    );
    let bb = heap_fn.add_block();
    heap_fn.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(p).deref()),
        span: sp,
    });
    let heap_fid = m.add_function(heap_fn);

    let mut write_then_read = Function::new("write_then_read_heap", Type::I32, sp);
    let wp = write_then_read.add_param(
        "p",
        Type::Ref {
            mutable: true,
            inner: Box::new(Type::I32),
        },
        true,
        sp,
    );
    let bb = write_then_read.add_block();
    write_then_read.block_mut(bb).push(Statement::Assign {
        place: Place::local(wp).deref(),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(123))),
        span: sp,
    });
    write_then_read.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(wp).deref()),
        span: sp,
    });
    let write_read_fid = m.add_function(write_then_read);

    let mut jit = LiveSession::new(m, verify_opts()).expect("compile");

    let err = expect_val_verify_fault(
        jit.call_by_name("read_uninit_stack", vec![]),
        "uninitialized stack read",
    );
    assert_eq!(err.kind, JitVerifyErrorKind::UninitializedRead);
    assert_eq!(err.func_name, "read_uninit_stack");
    assert_eq!(err.block_id.0, 0);
    assert_eq!(err.span, sp);

    #[repr(align(8))]
    struct Aligned8([u8; 8]);
    let mut cell = Aligned8([0u8; 8]);
    jit.with_shadow_buf(&mut cell.0, false, true, |s, ptr| {
        let mut ret = [0u8; 4];
        let err = expect_verify_fault(
            s.call_raw_verified(heap_fid, &[ptr], &mut ret),
            "uninitialized heap read",
        );
        assert_eq!(err.kind, JitVerifyErrorKind::UninitializedRead);
        assert_eq!(err.address, ptr as usize);
        assert_eq!(err.size, 4);
        assert_eq!(err.func_name, "read_heap_ref");

        // Writing first initializes the slot so a subsequent read succeeds.
        s.call_raw_verified(write_read_fid, &[ptr], &mut ret)
            .expect("write then read heap slot");
        assert_eq!(i32::from_ne_bytes(ret), 123);
    });
}

#[test]
fn stale_epoch_use_after_free_realloc_shrink_and_hot_swap_trap() {
    let sp = Span::new(4, 70, 80);
    let mut m = Module::new("stale_epoch");

    let buf_elem = ElemTypeId(0);
    m.table_types.push(TableTypeDef {
        buffer: Some(BufferLayout { narrow_bits: None }),
        id: buf_elem,
        name: "u32_buf".into(),
        elem_ty: Type::U32,
    });
    let buf_tid = TableId(0);
    m.tables.push(TableDef {
        id: buf_tid,
        name: "buf".into(),
        elem_type: buf_elem,
    });

    // 4a: Use-after-free across rt_drop_heap_ptr.
    let mut uaf = Function::new("uaf_after_drop", Type::I32, sp);
    let ref_ty = Type::Ref {
        mutable: true,
        inner: Box::new(Type::I32),
    };
    let owner = uaf.add_local("owner", ref_ty.clone(), true, sp);
    let alias = uaf.add_local("alias", ref_ty, false, sp);
    let bb = uaf.add_block();
    uaf.block_mut(bb).push(Statement::Assign {
        place: Place::local(owner),
        rvalue: Rvalue::Alloc {
            ty: Type::I32,
            count: Operand::Const(ConstValue::U32(1)),
        },
        span: sp,
    });
    uaf.block_mut(bb).push(Statement::Assign {
        place: Place::local(alias),
        rvalue: Rvalue::Use(Operand::copy_local(owner)),
        span: sp,
    });
    uaf.block_mut(bb).push(Statement::Drop {
        place: Place::local(owner),
        span: sp,
    });
    uaf.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(alias).deref()),
        span: sp,
    });
    m.add_function(uaf);

    // 4b: Use-after-realloc across a host trampoline Buffer::reserve growth.
    let mut realloc_fn = Function::new("stale_after_realloc", Type::U32, sp);
    let buf = realloc_fn.add_local("buf", Type::Table(buf_elem), true, sp);
    let h0 = realloc_fn.add_local("h0", Type::Handle(buf_tid), false, sp);
    let h1 = realloc_fn.add_local("h1", Type::Handle(buf_tid), false, sp);
    let h2 = realloc_fn.add_local("h2", Type::Handle(buf_tid), false, sp);
    let view = realloc_fn.add_local(
        "view",
        Type::Slice {
            mutable: false,
            elem: Box::new(Type::U32),
        },
        false,
        sp,
    );
    let zero = realloc_fn.add_local("zero", Type::U32, false, sp);
    let bb = realloc_fn.add_block();
    realloc_fn.block_mut(bb).push(Statement::Assign {
        place: Place::local(buf),
        rvalue: Rvalue::TableNew {
            table_id: buf_tid,
            capacity: Operand::Const(ConstValue::U32(2)),
        },
        span: sp,
    });
    for (h, val) in [(h0, 11u32), (h1, 22u32)] {
        realloc_fn.block_mut(bb).push(Statement::Assign {
            place: Place::local(h),
            rvalue: Rvalue::TableInsert {
                table: Place::local(buf),
                value: Operand::Const(ConstValue::U32(val)),
            },
            span: sp,
        });
    }
    realloc_fn.block_mut(bb).push(Statement::Assign {
        place: Place::local(view),
        rvalue: Rvalue::BufferView {
            table: Place::local(buf),
            mutable: false,
        },
        span: sp,
    });
    // Third push exceeds capacity=2, triggering host realloc & retiring the old view epoch.
    realloc_fn.block_mut(bb).push(Statement::Assign {
        place: Place::local(h2),
        rvalue: Rvalue::TableInsert {
            table: Place::local(buf),
            value: Operand::Const(ConstValue::U32(33)),
        },
        span: sp,
    });
    realloc_fn.block_mut(bb).push(Statement::Assign {
        place: Place::local(zero),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
        span: sp,
    });
    realloc_fn.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(view).index(zero)),
        span: sp,
    });
    m.add_function(realloc_fn);

    // 4c: Use-after-shrink when Buffer::pop truncates the tail element.
    let mut shrink_fn = Function::new("stale_after_shrink", Type::U32, sp);
    let sbuf = shrink_fn.add_local("buf", Type::Table(buf_elem), true, sp);
    let sh0 = shrink_fn.add_local("h0", Type::Handle(buf_tid), false, sp);
    let sh1 = shrink_fn.add_local("h1", Type::Handle(buf_tid), false, sp);
    let sview = shrink_fn.add_local(
        "view",
        Type::Slice {
            mutable: false,
            elem: Box::new(Type::U32),
        },
        false,
        sp,
    );
    let one = shrink_fn.add_local("one", Type::U32, false, sp);
    let bb = shrink_fn.add_block();
    shrink_fn.block_mut(bb).push(Statement::Assign {
        place: Place::local(sbuf),
        rvalue: Rvalue::TableNew {
            table_id: buf_tid,
            capacity: Operand::Const(ConstValue::U32(4)),
        },
        span: sp,
    });
    for (h, val) in [(sh0, 5u32), (sh1, 6u32)] {
        shrink_fn.block_mut(bb).push(Statement::Assign {
            place: Place::local(h),
            rvalue: Rvalue::TableInsert {
                table: Place::local(sbuf),
                value: Operand::Const(ConstValue::U32(val)),
            },
            span: sp,
        });
    }
    shrink_fn.block_mut(bb).push(Statement::Assign {
        place: Place::local(sview),
        rvalue: Rvalue::BufferView {
            table: Place::local(sbuf),
            mutable: false,
        },
        span: sp,
    });
    shrink_fn.block_mut(bb).push(Statement::TableSwapRemove {
        table: Place::local(sbuf),
        handle: Operand::copy_local(sh1),
        dst: None,
        span: sp,
    });
    shrink_fn.block_mut(bb).push(Statement::Assign {
        place: Place::local(one),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(1))),
        span: sp,
    });
    shrink_fn.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(sview).index(one)),
        span: sp,
    });
    m.add_function(shrink_fn);

    let mut swap_target = Function::new("hot_target", Type::I32, sp);
    let sbb = swap_target.add_block();
    swap_target.block_mut(sbb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(1)),
        span: sp,
    });
    let swap_id = m.add_function(swap_target.clone());

    let mut jit = LiveSession::new(m, verify_opts()).expect("compile");

    let err_uaf = expect_val_verify_fault(
        jit.call_by_name("uaf_after_drop", vec![]),
        "use-after-free",
    );
    assert!(
        matches!(
            err_uaf.kind,
            JitVerifyErrorKind::StaleEpoch { expected_epoch, actual_epoch } if actual_epoch > expected_epoch
        ),
        "unexpected UAF error: {err_uaf}"
    );
    assert_eq!(err_uaf.size, 4);
    assert_eq!(err_uaf.func_name, "uaf_after_drop");
    assert_eq!(err_uaf.block_id.0, 0);

    let err_realloc = expect_val_verify_fault(
        jit.call_by_name("stale_after_realloc", vec![]),
        "use-after-realloc",
    );
    assert!(
        matches!(
            err_realloc.kind,
            JitVerifyErrorKind::StaleEpoch { expected_epoch, actual_epoch } if actual_epoch > expected_epoch
        ),
        "unexpected realloc error: {err_realloc}"
    );
    assert_eq!(err_realloc.func_name, "stale_after_realloc");

    let err_shrink = expect_val_verify_fault(
        jit.call_by_name("stale_after_shrink", vec![]),
        "use-after-shrink",
    );
    assert!(
        matches!(
            err_shrink.kind,
            JitVerifyErrorKind::StaleEpoch { expected_epoch, actual_epoch } if actual_epoch > expected_epoch
        ),
        "unexpected shrink error: {err_shrink}"
    );
    assert_eq!(err_shrink.func_name, "stale_after_shrink");

    // 4d: Hot-swap bumps the verifier epoch monotonically.
    let epoch_before = jit.shadow_epoch();
    swap_target.id = swap_id;
    swap_target.block_mut(sbb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(2)),
        span: sp,
    });
    jit.hot_swap_function(swap_target).expect("hot swap");
    assert!(jit.shadow_epoch() > epoch_before);
    assert_eq!(jit.call_by_name("hot_target", vec![]).expect("post-swap call"), Value::I32(2));
}

#[test]
fn host_trampoline_boundary_rejects_undersized_and_uninit_buffers() {
    let sp = Span::new(5, 90, 100);
    let mut m = Module::new("trampoline_overrun");
    m.globals.push(GlobalDef {
        id: GlobalId(0),
        name: "g".into(),
        ty: Type::U32,
        init: ConstValue::U32(0x1234_5678),
        is_mut: true,
        is_param: false,
        span: sp,
    });

    // Function writes a 4-byte global into the caller's Ref<u32> across rt_read_global.
    let mut read_g = Function::new("read_global_into", Type::Unit, sp);
    let dst = read_g.add_param(
        "dst",
        Type::Ref {
            mutable: true,
            inner: Box::new(Type::U32),
        },
        true,
        sp,
    );
    let bb = read_g.add_block();
    read_g.block_mut(bb).push(Statement::Assign {
        place: Place::local(dst).deref(),
        rvalue: Rvalue::ReadGlobal(GlobalId(0)),
        span: sp,
    });
    read_g.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp,
    });
    let read_g_fid = m.add_function(read_g);

    // Function reads a 4-byte Ref<u32> into the global across rt_write_global.
    let mut write_g = Function::new("write_global_from", Type::Unit, sp);
    let src = write_g.add_param(
        "src",
        Type::Ref {
            mutable: false,
            inner: Box::new(Type::U32),
        },
        false,
        sp,
    );
    let bb = write_g.add_block();
    write_g.block_mut(bb).push(Statement::WriteGlobal {
        global: GlobalId(0),
        value: Operand::Copy(Place::local(src).deref()),
        span: sp,
    });
    write_g.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp,
    });
    let write_g_fid = m.add_function(write_g);

    let mut jit = LiveSession::new(m, verify_opts()).expect("compile");

    // Writing a 4-byte global into a 2-byte caller buffer is caught as OutOfBounds
    // at the JIT <-> Rust trampoline boundary before any byte is written.
    let mut tiny = [0u8; 2];
    let mut unit_ret = [];
    jit.with_shadow_buf(&mut tiny, true, true, |s, ptr| {
        let err = expect_verify_fault(
            s.call_raw_verified(read_g_fid, &[ptr], &mut unit_ret),
            "trampoline overrun write",
        );
        assert_eq!(err.kind, JitVerifyErrorKind::OutOfBounds);
        assert_eq!(err.size, 4);
        assert_eq!(err.region_len, Some(2));
    });

    // Writing a 4-byte global into a read-only caller buffer traps WriteToReadOnly.
    let mut ro = [0u8; 4];
    jit.with_shadow_buf(&mut ro, true, false, |s, ptr| {
        let err = expect_verify_fault(
            s.call_raw_verified(read_g_fid, &[ptr], &mut unit_ret),
            "trampoline write to read-only",
        );
        assert_eq!(err.kind, JitVerifyErrorKind::WriteToReadOnly);
    });

    // Reading an uninitialized caller buffer into WriteGlobal traps UninitializedRead.
    #[repr(align(4))]
    struct Aligned4([u8; 4]);
    let mut uninit = Aligned4([0u8; 4]);
    jit.with_shadow_buf(&mut uninit.0, false, true, |s, ptr| {
        let err = expect_verify_fault(
            s.call_raw_verified(write_g_fid, &[ptr], &mut unit_ret),
            "trampoline uninit read",
        );
        assert_eq!(err.kind, JitVerifyErrorKind::UninitializedRead);
    });

    // call_raw_verified must refuse sessions compiled without verify_memory.
    let mut fast_m = Module::new("fast_mode");
    let mut id_fn = Function::new("id", Type::I32, sp);
    let bb = id_fn.add_block();
    id_fn.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(1)),
        span: sp,
    });
    let fid = fast_m.add_function(id_fn);
    let mut fast = LiveSession::new(fast_m, JitOptions::default().with_verify(false)).expect("fast");
    assert!(!fast.verify_memory());
    let mut ret4 = [0u8; 4];
    assert!(matches!(
        fast.call_raw_verified(fid, &[], &mut ret4),
        Err(CraneliftError::Compile(_))
    ));
}
