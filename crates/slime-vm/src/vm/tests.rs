use super::*;
use crate::caps::NullCapabilities;
use slime_mir::{verify_all, ConstValue, Function, Operand};

#[test]
fn collection_trace_requires_known_owners_and_complete_history() {
    let module = Module::new("release_limits");
    let mut vm = Vm::new(&module);
    assert!(vm.collection_releases().is_err());
    vm.trace_collections();
    let trace = vm.collection_trace.as_mut().expect("enabled");
    let mut owner = TableInstance::new(0, None, vec![("v".into(), Type::I32)], 1);
    owner.collection_id = trace.create(CollectionId::Table);
    let converted = owner.into_columns().into_table(1);
    vm.drop_value(Value::Table(converted));
    vm.trace_collections();
    assert_eq!(vm.collection_releases(), Ok((1, &[CollectionId::Table(1)][..])));
    let trace = vm.collection_trace.as_mut().expect("enabled");
    for i in 2..=MAX_COLLECTIONS as u32 {
        assert_eq!(trace.create(CollectionId::Columns), Some(CollectionId::Columns(i)));
    }
    assert_eq!(trace.create(CollectionId::Table), None);
    assert!(vm.collection_releases().is_err());

    let mut external = Vm::new(&module);
    external.trace_collections();
    external.drop_value(Value::Columns(ColumnsInstance::new(None, Vec::new(), 0)));
    assert!(external.collection_releases().is_err());
}

#[test]
fn release_visits_discarded_rows_in_field_order() {
    let owner = |alloc_id| Value::Ref(RefTarget::Heap { alloc_id, steps: Vec::new() });
    let columns = [
        ColumnData::Generic(vec![owner(1), owner(3), owner(5)]),
        ColumnData::I32(vec![100, 200, 300]),
        ColumnData::Generic(vec![owner(2), owner(4), owner(6)]),
    ];
    let discarded = Releases::discarded(&columns, &[false, true, false]);
    assert_eq!(discarded.heap_ids, [1, 2, 5, 6]);
    assert_eq!(Releases::discarded(&columns, &[]).heap_ids, [1, 2, 3, 4, 5, 6]);
}

#[test]
fn callback_trap_reclaims_row_and_mutable_argument_scratch() {
    let span = Span::synthetic();
    let mut m = Module::new("trap_scratch");
    let elem = m.add_table_type("ints", Type::I32);
    let mut fail = Function::new("fail", Type::Bool, span);
    let reference = Type::Ref { mutable: true, inner: Box::new(Type::I32) };
    fail.add_param("row", reference.clone(), false, span);
    let entry = fail.add_block();
    fail.block_mut(entry).set_term(Terminator::Trap { code: TrapCode::Panic, span });
    let callback = m.add_function(fail);

    let mut outer = Function::new("outer", Type::Unit, span);
    outer.add_param("state", reference, false, span);
    let rows = outer.add_param("rows", Type::Table(elem), true, span);
    let entry = outer.add_block();
    outer.block_mut(entry).push(Statement::TableRetainMut {
        table: Place::local(rows),
        callback,
        extra_args: vec![],
        span,
    });
    outer.block_mut(entry).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span,
    });
    let id = m.add_function(outer);
    verify_all(&mut m).expect("verify");
    let mut vm = Vm::new(&m);
    let saved = vm.alloc_temp(Value::I32(99));
    let mut table = TableInstance::new(0, None, vec![("value".into(), Type::I32)], 1);
    table.insert(Value::I32(7)).expect("insert");
    for _ in 0..4 {
        let before = vm.steps;
        let result = vm.call_with_mut_first(
            id, Value::I32(0), vec![Value::Table(table.clone())], &mut NullCapabilities, None,
        );
        assert!(matches!(result, Err(VmError::Trap { code: TrapCode::Panic, .. })));
        assert!(vm.steps > before);
        assert!(vm.frames.is_empty());
        assert_eq!(vm.temp_cells.len(), 1);
        assert_eq!(vm.temp_cells.get(&saved), Some(&Value::I32(99)));
    }
}

#[test]
fn vm_image_cache_reuses_literals_step_and_parking_metadata() {
    let span = slime_mir::Span::default();
    let mut module = Module::new("cache");
    let mut first = Function::new("lit_a", Type::U64, span);
    let a_local = first.add_local(
        "s",
        Type::Slice {
            mutable: false,
            elem: Box::new(Type::U32),
        },
        false,
        span,
    );
    let a_entry = first.add_block();
    first.block_mut(a_entry).push(Statement::Assign {
        place: Place::local(a_local),
        rvalue: Rvalue::StaticBytes(b"abc".to_vec()),
        span,
    });
    first.block_mut(a_entry).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::U64(3)),
        span,
    });
    let a_id = module.add_function(first);

    let mut second = Function::new("step_fn", Type::Unit, span);
    second.is_step = true;
    let b_local = second.add_local(
        "s",
        Type::Slice {
            mutable: false,
            elem: Box::new(Type::U32),
        },
        false,
        span,
    );
    let b_entry = second.add_block();
    second.block_mut(b_entry).push(Statement::Assign {
        place: Place::local(b_local),
        rvalue: Rvalue::StaticBytes(b"abc".to_vec()),
        span,
    });
    second.block_mut(b_entry).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span,
    });
    let step_id = module.add_function(second);

    let cache = VmImageCache::new(&module);
    assert_eq!(cache.literals.as_ref().map(|p| p.len()), Some(1));
    assert_eq!(cache.step, Some(step_id));
    assert!(!cache.needs_parking);

    let image = VmImage::from_cache(&module, &cache);
    assert_eq!(image.default_step(), Some(step_id));
    let mut vm = image.instantiate();
    assert_eq!(
        vm.call(a_id, Vec::new(), &mut NullCapabilities, None)
            .expect("cached literal call"),
        Value::U64(3)
    );

    let mut parked = Module::new("parked");
    let mut wait_fn = Function::new("wait_fn", Type::Unit, span);
    wait_fn.intrinsic = Some(MirIntrinsic::ChanRecvWait { elem_ty: Type::I32 });
    let wait_entry = wait_fn.add_block();
    wait_fn.block_mut(wait_entry).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span,
    });
    let _wait_id = parked.add_function(wait_fn);
    let mut main_fn = Function::new("main", Type::I32, span);
    let main_entry = main_fn.add_block();
    main_fn.block_mut(main_entry).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(42)),
        span,
    });
    let main_id = parked.add_function(main_fn);
    let parked_cache = VmImageCache::new(&parked);
    assert!(parked_cache.needs_parking);
    let mut parked_vm = VmImage::from_cache(&parked, &parked_cache).instantiate();
    assert_eq!(
        parked_vm.call(main_id, Vec::new(), &mut NullCapabilities, None),
        Ok(Value::I32(42))
    );
}
