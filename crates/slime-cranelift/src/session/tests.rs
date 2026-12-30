use super::*;
use slime_mir::{ConstValue, Operand, Place, Rvalue, Statement, Terminator};

#[test]
fn module_swap_publishes_all_bodies_or_none() {
    let span = Span::synthetic();
    let revision = |values: [i32; 3]| {
        let mut module = Module::new("transaction");
        for (name, n) in ["first", "second", "stable"].into_iter().zip(values) {
            let mut f = Function::new(name, Type::I32, span);
            let entry = f.add_block();
            f.block_mut(entry).set_term(Terminator::Return {
                value: Operand::Const(ConstValue::I32(n)),
                span,
            });
            module.add_function(f);
        }
        module
    };
    let mut session = LiveSession::new(revision([1, 2, 3]), JitOptions {
        verify_mode: VerifyMode::Full,
        ..Default::default()
    }).expect("create session");
    let original = session.pin_epoch();
    let generation = session.generation();
    let mut invalid = revision([10, 20, 3]);
    invalid.functions[1].blocks.clear();
    assert!(session.hot_swap_module(invalid, || panic!("invalid revision reached host")).is_err());
    assert_eq!(session.hot_swap_module(revision([10, 20, 3]), || false).expect("reject staged revision"), None);
    assert_eq!(session.generation(), generation);
    assert_eq!(session.call_by_name("first", vec![]).expect("invoke original"), Value::I32(1));
    assert_eq!(session.hot_swap_module(revision([10, 20, 3]), || true).expect("commit batch"), Some(2));
    assert_eq!(session.generation(), generation + 1);
    let updated = session.pin_epoch();
    let owners = session.epoch.modules.len();
    assert_eq!(session.hot_swap_module(revision([11, 21, 3]), || true).expect("update literals"), Some(2));
    assert_eq!(session.epoch.modules.len(), owners);
    for (pin, values) in [(original, [1, 2, 3]), (updated, [10, 20, 3]),
                          (session.pin_epoch(), [11, 21, 3])] {
        for (index, n) in values.into_iter().enumerate() {
            let value = session.call_in_epoch(&pin, FuncId(index as u32), vec![], &mut NullCapabilities);
            assert_eq!(value.expect("invoke pinned generation"), Value::I32(n));
        }
    }
}

#[test]
fn prepared_callback_runs_concurrent_epochs_with_zero_allocs() {
    use crate::trampoline::allocation_probe::calls;

    let span = Span::synthetic();
    let make = |val: f32| {
        let mut f = Function::new("gain", Type::F32, span);
        f.is_no_alloc = true;
        let buf = f.add_param(
            "buf",
            Type::Slice {
                mutable: true,
                elem: Box::new(Type::F32),
            },
            true,
            span,
        );
        let idx = f.add_local("idx", Type::U32, false, span);
        let bb = f.add_block();
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(idx),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
            span,
        });
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(buf).index(idx),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(val))),
            span,
        });
        f.block_mut(bb).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::F32(val)),
            span,
        });
        f
    };
    let mut m = Module::new("rt_cb");
    let id = m.add_function(make(0.25));
    let mut session = LiveSession::new(
        m,
        JitOptions {
            verify_mode: VerifyMode::Full,
            ..Default::default()
        },
    )
    .expect("session");
    let ep1 = session.pin_epoch();
    let mut cb = session.prepare_callback(id).expect("prepared");
    let mut args = [HostArg::Slice {
        elem_ty: Type::F32,
        elems: vec![Value::F32(0.0); 64],
    }];
    let mut caps = NullCapabilities;
    assert!(cb.call_in_epoch(&ep1, &mut args, &mut caps).is_ok());

    let mut next = make(0.75);
    next.id = id;
    session.hot_swap_function(next).expect("swap");
    let ep2 = session.pin_epoch();

    let before = calls();
    let r1 = cb.call_in_epoch(&ep1, &mut args, &mut caps).expect("ep1");
    let r2 = cb.call_in_epoch(&ep2, &mut args, &mut caps).expect("ep2");
    let allocs = calls().wrapping_sub(before);
    assert_eq!(allocs, 0, "prepared callback allocated on hot epoch swap");
    assert!(r1.bit_eq(&Value::F32(0.25)));
    assert!(r2.bit_eq(&Value::F32(0.75)));
    assert_eq!(cb.alloc_count(), 0);

    // Cross-session epoch with matching func_id/param_count/StructId(0) but a
    // larger struct layout must be rejected before touching `cb.frame`.
    use slime_mir::{FieldDef, StructDef};
    let mut other_m = Module::new("other_session");
    let big_sid = other_m.add_struct(StructDef {
        id: StructId(0),
        name: "Big".into(),
        fields: vec![
            FieldDef { name: "a".into(), ty: Type::U64, span, default_value: None },
            FieldDef { name: "b".into(), ty: Type::U64, span, default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span,
    });
    let mut other_f = Function::new("gain", Type::F32, span);
    other_f.is_no_alloc = true;
    let _big = other_f.add_param("big", Type::Struct(big_sid), false, span);
    let ob = other_f.add_block();
    other_f.block_mut(ob).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::F32(9.0)),
        span,
    });
    let other_id = other_m.add_function(other_f);
    let mut other_session = LiveSession::new(other_m, JitOptions::default()).expect("other");
    let foreign_ep = other_session.pin_epoch();
    assert!(matches!(
        cb.call_in_epoch(&foreign_ep, &mut args, &mut caps),
        Err(CraneliftError::Compile(msg)) if msg.contains("session")
    ));
    assert!(matches!(
        other_session.call_in_epoch(&ep1, other_id, vec![], &mut caps),
        Err(CraneliftError::Compile(msg)) if msg.contains("session")
    ));
    drop(foreign_ep);
    drop(ep1);
    drop(ep2);
}

#[test]
fn warmed_callback_keeps_host_storage_across_edits() {
    use crate::trampoline::allocation_probe::calls;

    let span = Span::synthetic();
    let render = |result| {
        let mut f = Function::new("render", Type::I32, span);
        f.is_no_alloc = true;
        f.add_param("buffer", Type::Slice {
            mutable: true, elem: Box::new(Type::F32),
        }, true, span);
        let block = f.add_block();
        f.block_mut(block).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::I32(result)), span,
        });
        f
    };
    let mut m = Module::new("host_allocations");
    let id = m.add_function(render(1));
    let mut other = render(20);
    other.name = "unrelated".into();
    let other_id = m.add_function(other.clone());
    let mut session = LiveSession::new(m, JitOptions {
        verify_mode: VerifyMode::Full,
        ..Default::default()
    }).expect("compile callback");
    let mut args = [HostArg::Slice {
        elem_ty: Type::F32, elems: vec![Value::F32(1.0); 256],
    }];
    let mut call = |session: &mut LiveSession, callback, expected| {
        let before = calls();
        let result = session.call_with_host_args(callback, &mut args, &mut NullCapabilities);
        let allocations = calls().wrapping_sub(before);
        assert_eq!(result.expect("callback"), Value::I32(expected));
        allocations
    };
    assert!(call(&mut session, id, 1) > 0, "first use must allocate the host frame");
    assert_eq!(call(&mut session, id, 1), 0, "warm call allocated");
    assert!(call(&mut session, other_id, 20) > 0, "second callback was cold");
    for _ in 0..3 {
        assert_eq!(call(&mut session, id, 1), 0, "switching to a warmed callback allocated");
        assert_eq!(call(&mut session, other_id, 20), 0, "switching back allocated");
    }
    other.id = other_id;
    other.is_no_alloc = false;
    session.hot_swap_function(other).expect("edit unrelated function");
    assert!(session.callbacks[other_id.index()].is_none(), "edited frame still cached");
    assert_eq!(call(&mut session, id, 1), 0, "unrelated edit discarded storage");
    for result in 2..=5 {
        let mut edit = render(result);
        edit.id = id;
        session.hot_swap_function(edit).expect("compatible body edit");
        assert_eq!(call(&mut session, id, result), 0, "first call after edit allocated");
    }
    let mut ordinary = render(6);
    ordinary.id = id;
    ordinary.is_no_alloc = false;
    session.hot_swap_function(ordinary).expect("remove no-alloc annotation");
    assert!(session.callbacks[id.index()].is_none(), "ineligible callback still cached");
    assert!(call(&mut session, id, 6) > 0, "ordinary path must marshal new arguments");
}

#[test]
fn slice_header_guards_length_and_indexing() {
    let sp = Span::new(0, 1, 2);
    let mut m = Module::new("slice_guards");

    let mut get_len = Function::new("get_len", Type::U32, sp);
    let ps = get_len.add_param(
        "s",
        Type::Slice {
            mutable: false,
            elem: Box::new(Type::I32),
        },
        false,
        sp,
    );
    let out = get_len.add_local("out", Type::U32, false, sp);
    let b0 = get_len.add_block();
    get_len.block_mut(b0).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::Len(Place::local(ps)),
        span: sp,
    });
    get_len.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(out),
        span: sp,
    });
    let len_fid = m.add_function(get_len);

    let mut read_at = Function::new("read_at", Type::I32, sp);
    let ps2 = read_at.add_param(
        "s",
        Type::Slice {
            mutable: false,
            elem: Box::new(Type::I32),
        },
        false,
        sp,
    );
    let idx = read_at.add_param("idx", Type::U32, false, sp);
    let b0 = read_at.add_block();
    read_at.block_mut(b0).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(ps2).index(idx)),
        span: sp,
    });
    let read_fid = m.add_function(read_at);

    let mut session = match LiveSession::new(m, JitOptions::default()) {
        Ok(s) => s,
        Err(e) => panic!("compile failed: {}", e),
    };

    let mut backing = [42_i32, 7];
    let ptr = backing.as_mut_ptr() as u64;
    let mut header = AlignedBuf::new_zeroed(NATIVE_SLICE_SIZE as usize);
    let p_off = NATIVE_SLICE_PTR_OFF as usize;
    let l_off = NATIVE_SLICE_LEN_OFF as usize;
    let (back_sid, _) = session.host.shadow.register_heap(
        None,
        backing.as_mut_ptr() as usize,
        std::mem::size_of_val(&backing),
        RegionKind::SliceBacking,
        true,
        true,
    );
    let (hdr_sid, _) = session.host.shadow.register_heap(
        None,
        header.as_mut_ptr() as usize,
        header.byte_len(),
        RegionKind::HostBuffer,
        false,
        true,
    );
    for (base, len, expected) in [
        (0, u64::from(u32::MAX) + 1, TrapCode::IntegerOverflow as u32),
        (0, 4, TrapCode::OutOfBounds as u32),
        (ptr + 1, 1, TrapCode::Alignment as u32),
        (u64::MAX - 3, 2, TrapCode::OutOfBounds as u32),
        (0, 0, 0),
        (ptr + 1, 0, 0),
        (ptr, 2, 0),
    ] {
        header.as_bytes_mut()[p_off..p_off + 8].copy_from_slice(&base.to_ne_bytes());
        header.as_bytes_mut()[l_off..l_off + 8].copy_from_slice(&len.to_ne_bytes());
        let args = [header.as_mut_ptr() as u64, 0];
        let mut ret = [0u8; 4];
        let status = with_scoped_host(&session.epoch.dispatch, &mut session.host, 64, |ctx| {
            call_dispatch(ctx, len_fid.0, &args[..1], &mut ret)
        });
        assert_eq!(status, expected, "length, base={base} len={len}");
        if status == 0 {
            assert_eq!(u32::from_ne_bytes(ret), len as u32);
        }
        let status = with_scoped_host(&session.epoch.dispatch, &mut session.host, 64, |ctx| {
            call_dispatch(ctx, read_fid.0, &args, &mut ret)
        });
        let read_status = if len == 0 { TrapCode::OutOfBounds as u32 } else { expected };
        assert_eq!(status, read_status, "index, base={base} len={len}");
        if status == 0 {
            assert_eq!(i32::from_ne_bytes(ret), 42);
        }
    }
    session.host.shadow.retire_heap_many(&[hdr_sid, back_sid], RetireReason::ScopeExit);
}

#[test]
fn guard_canary_detects_overrun_and_underflow_across_trampoline() {
    let m = Module::new("canary_test");
    let mut host = JitHostState::new_with_verify(Arc::new(m), true).expect("host");
    let mut buf = host.alloc_buf_zeroed(13);
    let (_, epoch) = host.shadow.register_heap(
        buf.guard_id(),
        buf.as_mut_ptr() as usize,
        buf.byte_len(),
        RegionKind::HostBuffer,
        true,
        true,
    );
    assert_eq!(host.check_buf_canary(&buf, epoch), 0);

    // Corrupt first byte past logical length (trailing canary offset +13).
    buf.corrupt_canary_for_test(13);
    assert_eq!(host.check_buf_canary(&buf, epoch), JIT_VERIFY_TRAP_CODE);
    let err = host.shadow.take_error().expect("trailing canary error");
    assert_eq!(
        err.kind,
        crate::shadow::JitVerifyErrorKind::CanaryCorrupted { byte_offset: 13 }
    );
    assert_eq!(err.region_len, Some(13));
    assert_eq!(err.expected_epoch, Some(epoch));

    // Corrupt byte immediately before logical base (leading canary offset -1).
    let mut buf2 = host.alloc_buf_zeroed(8);
    let (_, epoch2) = host.shadow.register_heap(
        buf2.guard_id(),
        buf2.as_mut_ptr() as usize,
        buf2.byte_len(),
        RegionKind::HostBuffer,
        true,
        true,
    );
    buf2.corrupt_canary_for_test(-1);
    assert_eq!(host.check_buf_canary(&buf2, epoch2), JIT_VERIFY_TRAP_CODE);
    let err2 = host.shadow.take_error().expect("leading canary error");
    assert_eq!(
        err2.kind,
        crate::shadow::JitVerifyErrorKind::CanaryCorrupted { byte_offset: -1 }
    );
}
