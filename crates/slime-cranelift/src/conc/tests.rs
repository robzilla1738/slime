use super::*;

#[test]
fn scoped_workers_keep_local_handles_and_share_release_order() {
    use crate::layout::CollectionHandle;
    use slime_vm::value::CollectionId::Table;

    let module = Arc::new(Module::new("worker_trace"));
    let mut parent = JitHostState::new(module.clone()).expect("host");
    let ordinary = spawn_child_host(module.clone(), parent.sync.clone(), crate::trampoline::ScopedCapsSlot::default());
    assert!(ordinary.collection_trace.is_none());

    parent.trace_collections();
    let mut first = spawn_child_host(module.clone(), parent.sync.clone(), crate::trampoline::ScopedCapsSlot::default());
    let mut second = spawn_child_host(module, parent.sync.clone(), crate::trampoline::ScopedCapsSlot::default());
    let one = first.collection_trace.as_mut().expect("first worker");
    let two = second.collection_trace.as_mut().expect("second worker");
    let handle = CollectionHandle::Table(1);
    one.create(handle);
    two.create(handle);
    two.release(handle);
    one.release(handle);
    assert_eq!(parent.collection_releases(), Ok((2, vec![Table(2), Table(1)])));

    // An unknown owner in a worker must invalidate the shared transcript.
    one.release(CollectionHandle::Columns(1));
    assert!(parent.collection_releases().is_err());
}

#[test]
fn lock_enforces_owner_and_clears_on_drop() {
    let module = Arc::new(Module::new("owners"));
    let mut host = JitHostState::new(module.clone()).expect("host");
    let mut bytes = [0u8; 8];
    let status = crate::trampoline::with_scoped_host(
        &crate::trampoline::DispatchTable::new(0), &mut host, 1,
        |ctx| rt_lock_new(ctx, [1u8; 8].as_ptr(), 8, bytes.as_mut_ptr()),
    );
    assert_eq!(status, 0);
    let id = u64::from_ne_bytes(bytes);

    assert!(host.lock_acquire(id).is_ok());
    assert!(matches!(host.lock_acquire(id), Err(TrapCode::Panic)));

    let sync = Arc::clone(&host.sync);
    let wrong_owner = std::thread::spawn(move || {
        let mut other = spawn_child_host(module, sync, Default::default());
        other.lock_release(id)
    }).join().expect("thread join");
    assert_eq!(wrong_owner, Err(TrapCode::Panic));
    assert_eq!(host.lock_release(id), Ok(()));
    assert_eq!(host.lock_release(id), Err(TrapCode::Panic));

    assert!(host.lock_acquire(id).is_ok());
    assert!(matches!(host.sync.lock_drop(id), Ok(Some(_))));
    assert!(matches!(host.lock_acquire(id), Err(TrapCode::StaleHandle)));
    assert_eq!(host.lock_release(id), Err(TrapCode::StaleHandle));
    assert!(matches!(host.sync.lock_drop(id), Err(TrapCode::StaleHandle)));
}

#[test]
fn par_handles_transfer_remaps_new_ids_drops_orphans_and_preserves_trace() {
    use crate::iter::buffer::Buffer;
    use crate::layout::CollectionHandle;
    use slime_mir::{
        BufferLayout, ElemTypeId, FieldDef, Function, MirIntrinsic, ParIndexBase, ParWriteMeta,
        Span, StructDef, StructId, TableDef, TableId, TableTypeDef, Type,
    };
    use slime_vm::value::CollectionId;

    let sp = Span::synthetic();
    let mut m = Module::new("par_handles_test");
    let tt = ElemTypeId(0);
    m.table_types.push(TableTypeDef {
        buffer: Some(BufferLayout { narrow_bits: None }),
        id: tt,
        name: "u8_buf".into(),
        elem_ty: Type::U32,
    });
    m.tables.push(TableDef {
        id: TableId(0),
        name: "buf".into(),
        elem_type: tt,
    });
    let elem_ty = Type::Table(tt);
    let slice_ty = Type::Slice { mutable: true, elem: Box::new(elem_ty.clone()) };
    let env_sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "env".into(),
        fields: vec![FieldDef { name: "w0".into(), ty: slice_ty, span: sp, default_value: None }],
        is_copy: false,
        is_world: false,
        span: sp,
    });
    let leaf_fid = m.add_function(Function::new("leaf", Type::Unit, sp));
    let merge_fid = m.add_function(Function::new("merge", Type::Unit, sp));
    let mut pf = Function::new("par", Type::U32, sp);
    pf.intrinsic = Some(MirIntrinsic::ParForReduce {
        elem_ty: Type::U32,
        map_leaf: leaf_fid,
        merge: merge_fid,
        disjoint_writes: Some(Box::new(ParWriteMeta {
            env_struct: env_sid,
            write_fields: vec![0],
            index_base: ParIndexBase::Zero,
            binder_signed_i32: false,
        })),
    });
    m.add_function(pf);
    let module = Arc::new(m);

    let mut host = JitHostState::new_with_verify(Arc::clone(&module), true).expect("host");
    host.trace_collections();
    let stride = crate::layout::array_elem_stride(&host.module, &elem_ty).expect("stride") as usize;
    let mut backing = vec![0u8; 2 * stride];
    let mut old_ids = [0u64; 2];
    for (i, slot) in old_ids.iter_mut().enumerate() {
        let id = host.next_table_handle;
        host.next_table_handle += 1;
        let buf = Buffer::new(&host.module, 0, Type::U32, 4, &mut host.shadow).expect("buf");
        host.buffers.insert(id, buf);
        host.collection_trace.as_mut().expect("trace").create(CollectionHandle::Table(id));
        backing[i * stride..i * stride + 8].copy_from_slice(&id.to_ne_bytes());
        *slot = id;
    }
    let old0 = old_ids[0];
    let old1 = old_ids[1];
    let read_slot = |bytes: &[u8], i: usize| -> u64 {
        u64::from_ne_bytes(bytes[i * stride..i * stride + 8].try_into().expect("u64"))
    };
    let mut env_buf = AlignedBuf::new_zeroed(16);
    env_buf.as_bytes_mut()[0..8].copy_from_slice(&(backing.as_mut_ptr() as u64).to_ne_bytes());
    env_buf.as_bytes_mut()[8..16].copy_from_slice(&2u64.to_ne_bytes());
    let ctx_id = 77u64;
    host.sync.shared_cells.lock().unwrap_or_else(|e| e.into_inner()).insert(
        ctx_id,
        (Arc::new(AtomicU64::new(1)), Arc::new(AtomicU64::new(1)), Some(env_buf)),
    );

    let (plan, pool_mu) = par_handles::prepare_par_handles(&mut host, leaf_fid.0, 2, ctx_id)
        .expect("prepare")
        .expect("plan");
    assert!(host.buffers.is_empty());

    // Worker 0 drops old0, creates a new handle `base_tbl`, stores it in backing[0], and leaves one orphan temp.
    let mut c0 = spawn_child_host(Arc::clone(&module), Arc::clone(&host.sync), Default::default());
    par_handles::attach_par_child(&pool_mu, &plan, 0..1, &mut c0).expect("attach0");
    assert_eq!(c0.release_collections([CollectionHandle::Table(old0)], true), 0);
    let new0 = c0.next_table_handle;
    c0.next_table_handle += 1;
    c0.buffers.insert(new0, Buffer::new(&c0.module, 0, Type::U32, 4, &mut c0.shadow).expect("new0"));
    c0.collection_trace.as_mut().expect("trace").create(CollectionHandle::Table(new0));
    backing[0..8].copy_from_slice(&new0.to_ne_bytes());
    let orphan = c0.next_table_handle;
    c0.next_table_handle += 1;
    c0.buffers.insert(orphan, Buffer::new(&c0.module, 0, Type::U32, 4, &mut c0.shadow).expect("orphan"));
    c0.collection_trace.as_mut().expect("trace").create(CollectionHandle::Table(orphan));
    par_handles::merge_par_child(&pool_mu, &plan, 0..1, &mut c0);

    // Worker 1 drops old1 and writes the colliding raw ID `new0` into backing[1].
    let mut c1 = spawn_child_host(Arc::clone(&module), Arc::clone(&host.sync), Default::default());
    par_handles::attach_par_child(&pool_mu, &plan, 1..2, &mut c1).expect("attach1");
    assert_eq!(c1.release_collections([CollectionHandle::Table(old1)], true), 0);
    let new1 = c1.next_table_handle;
    assert_eq!(new1, new0, "siblings start at the same base_tbl");
    c1.next_table_handle += 1;
    c1.buffers.insert(new1, Buffer::new(&c1.module, 0, Type::U32, 4, &mut c1.shadow).expect("new1"));
    c1.collection_trace.as_mut().expect("trace").create(CollectionHandle::Table(new1));
    backing[stride..stride + 8].copy_from_slice(&new1.to_ne_bytes());
    par_handles::merge_par_child(&pool_mu, &plan, 1..2, &mut c1);

    let pool = pool_mu.into_inner().unwrap_or_else(|e| e.into_inner());
    par_handles::finish_par_handles(&mut host, pool).expect("finish");
    let got0 = read_slot(&backing, 0);
    let got1 = read_slot(&backing, 1);
    assert_ne!(got0, got1, "colliding sibling handles must be remapped apart");
    assert!(host.buffers.contains_key(&got0) && host.buffers.contains_key(&got1));
    assert_eq!(host.buffers.len(), 2);
    assert_eq!(host.release_collections([CollectionHandle::Table(got0), CollectionHandle::Table(got1)], true), 0);
    let (created, released) = host.collection_releases().expect("trace must stay complete");
    assert_eq!(created, 5, "old0, old1, new0, orphan, new1");
    assert_eq!(released.len(), 5);
    assert!(released.contains(&CollectionId::Table(1)));
    assert!(released.contains(&CollectionId::Table(2)));
    assert!(released.contains(&CollectionId::Table(3)));
    assert!(released.contains(&CollectionId::Table(4)));
    assert!(released.contains(&CollectionId::Table(5)));
}

#[test]
fn par_handles_attach_rolls_back_atomically_and_finish_charges_grown_and_new() {
    use crate::iter::buffer::Buffer;
    use crate::iter::columns::HostColumns;
    use crate::layout::CollectionHandle;
    use crate::runtime::HostTable;
    use slime_mir::{
        BufferLayout, ElemTypeId, FieldDef, Function, MirIntrinsic, ParIndexBase, ParWriteMeta,
        Span, StructDef, StructId, TableDef, TableId, TableTypeDef, Type,
    };
    use slime_vm::{ColumnsInstance, TableInstance};

    let sp = Span::synthetic();
    let mut m = Module::new("par_r2_test");
    let tt = ElemTypeId(0);
    m.table_types.push(TableTypeDef {
        buffer: Some(BufferLayout { narrow_bits: None }),
        id: tt,
        name: "u32_buf".into(),
        elem_ty: Type::U32,
    });
    m.tables.push(TableDef { id: TableId(0), name: "buf".into(), elem_type: tt });
    let elem_ty = Type::Table(tt);
    let col_ty = Type::Columns(tt);
    let slice_ty = Type::Slice { mutable: true, elem: Box::new(elem_ty.clone()) };
    let env_sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "env".into(),
        fields: vec![
            FieldDef { name: "w0".into(), ty: slice_ty, span: sp, default_value: None },
            FieldDef {
                name: "w1".into(),
                ty: Type::Slice { mutable: true, elem: Box::new(col_ty) },
                span: sp,
                default_value: None,
            },
        ],
        is_copy: false,
        is_world: false,
        span: sp,
    });
    let leaf_fid = m.add_function(Function::new("leaf", Type::Unit, sp));
    let merge_fid = m.add_function(Function::new("merge", Type::Unit, sp));
    let mut pf = Function::new("par", Type::U32, sp);
    pf.intrinsic = Some(MirIntrinsic::ParForReduce {
        elem_ty: Type::U32,
        map_leaf: leaf_fid,
        merge: merge_fid,
        disjoint_writes: Some(Box::new(ParWriteMeta {
            env_struct: env_sid,
            write_fields: vec![0, 1],
            index_base: ParIndexBase::Zero,
            binder_signed_i32: false,
        })),
    });
    m.add_function(pf);
    let module = Arc::new(m);

    let stride = crate::layout::array_elem_stride(&module, &elem_ty).expect("stride") as usize;
    let cstride = crate::layout::array_elem_stride(&module, &Type::Columns(tt)).expect("cstride") as usize;

    // 1. Atomic attach rollback: `[id0, id0, missing]` (pending.pop pops `missing`? No, put `[missing, id0, id0]` so `id0` pops first!).
    let mut host = JitHostState::new_with_verify(Arc::clone(&module), true).expect("host");
    host.trace_collections();
    let id0 = host.next_table_handle;
    host.next_table_handle += 1;
    let mut b0 = Buffer::new(&host.module, 0, Type::U32, 4, &mut host.shadow).expect("b0");
    b0.charged_bytes = 16;
    host.buffers.insert(id0, b0);
    host.collection_trace.as_mut().expect("trace").create(CollectionHandle::Table(id0));

    let mut backing = vec![0u8; 3 * stride];
    backing[0..8].copy_from_slice(&id0.to_ne_bytes());
    backing[stride..stride + 8].copy_from_slice(&id0.to_ne_bytes());
    backing[2 * stride..2 * stride + 8].copy_from_slice(&id0.to_ne_bytes());
    let mut cbacking = vec![0u8; 3 * cstride];
    let mut env_buf = AlignedBuf::new_zeroed(32);
    env_buf.as_bytes_mut()[0..8].copy_from_slice(&(backing.as_mut_ptr() as u64).to_ne_bytes());
    env_buf.as_bytes_mut()[8..16].copy_from_slice(&3u64.to_ne_bytes());
    env_buf.as_bytes_mut()[16..24].copy_from_slice(&(cbacking.as_mut_ptr() as u64).to_ne_bytes());
    env_buf.as_bytes_mut()[24..32].copy_from_slice(&3u64.to_ne_bytes());
    let ctx_id = 88u64;
    host.sync.shared_cells.lock().unwrap_or_else(|e| e.into_inner()).insert(
        ctx_id,
        (Arc::new(AtomicU64::new(1)), Arc::new(AtomicU64::new(1)), Some(env_buf)),
    );
    let (plan, pool_mu) = par_handles::prepare_par_handles(&mut host, leaf_fid.0, 3, ctx_id)
        .expect("prepare")
        .expect("plan");
    // Overwrite slot 0 with a bogus handle so LIFO pop visits `id0` first, then fails on `999`.
    backing[0..8].copy_from_slice(&999u64.to_ne_bytes());
    let mut bad_child = spawn_child_host(Arc::clone(&module), Arc::clone(&host.sync), Default::default());
    assert_eq!(
        par_handles::attach_par_child(&pool_mu, &plan, 0..3, &mut bad_child),
        Err(TrapCode::StaleHandle as u32)
    );
    assert!(bad_child.buffers.is_empty(), "failed attach must roll back id0 into pool");
    backing[0..8].copy_from_slice(&id0.to_ne_bytes());
    let pool = pool_mu.into_inner().unwrap_or_else(|e| e.into_inner());
    par_handles::finish_par_handles(&mut host, pool).expect("finish restores id0");
    assert!(host.buffers.contains_key(&id0));
    assert_eq!(host.release_collections([CollectionHandle::Table(id0)], true), 0);
    assert_eq!(host.collection_releases().expect("trace complete").1.len(), 1);

    // 2. Memory budget catches grown existing buffer (`16 -> 4096`) and charges new `HostTable`/`HostColumns`.
    let mut bhost = JitHostState::new(Arc::clone(&module)).expect("bhost");
    bhost.memory_budget = crate::limits::MemoryBudget::new(1024);
    let bid = bhost.next_table_handle;
    bhost.next_table_handle += 1;
    let mut b = Buffer::new(&bhost.module, 0, Type::U32, 4, &mut bhost.shadow).expect("b");
    b.charged_bytes = 16;
    bhost.memory_budget.try_charge(16).expect("charge");
    bhost.buffers.insert(bid, b);
    let mut bback = vec![0u8; stride];
    bback[0..8].copy_from_slice(&bid.to_ne_bytes());
    let mut cback = vec![0u8; cstride];
    let mut benv = AlignedBuf::new_zeroed(32);
    benv.as_bytes_mut()[0..8].copy_from_slice(&(bback.as_mut_ptr() as u64).to_ne_bytes());
    benv.as_bytes_mut()[8..16].copy_from_slice(&1u64.to_ne_bytes());
    benv.as_bytes_mut()[16..24].copy_from_slice(&(cback.as_mut_ptr() as u64).to_ne_bytes());
    benv.as_bytes_mut()[24..32].copy_from_slice(&1u64.to_ne_bytes());
    let bctx = 89u64;
    bhost.sync.shared_cells.lock().unwrap_or_else(|e| e.into_inner()).insert(
        bctx,
        (Arc::new(AtomicU64::new(1)), Arc::new(AtomicU64::new(1)), Some(benv)),
    );
    let (bplan, bpool_mu) = par_handles::prepare_par_handles(&mut bhost, leaf_fid.0, 1, bctx)
        .expect("bprepare")
        .expect("bplan");
    let mut bc = spawn_child_host(Arc::clone(&module), Arc::clone(&bhost.sync), Default::default());
    par_handles::attach_par_child(&bpool_mu, &bplan, 0..1, &mut bc).expect("battach");
    let grown = bc.buffers.get_mut(&bid).expect("attached");
    grown.reserve(1024, &mut bc.shadow, &bc.module).expect("grow");
    let new_col = bc.next_columns_handle;
    bc.next_columns_handle += 1;
    let cinst = ColumnsInstance::new(None, vec![("v".into(), Type::U32)], 8);
    bc.columns.insert(new_col, HostColumns::new(&bc.module, cinst, Type::U32));
    cback[0..8].copy_from_slice(&new_col.to_ne_bytes());
    par_handles::merge_par_child(&bpool_mu, &bplan, 0..1, &mut bc);
    let bpool = bpool_mu.into_inner().unwrap_or_else(|e| e.into_inner());
    let fin = par_handles::finish_par_handles(&mut bhost, bpool);
    assert_eq!(fin, Err(TrapCode::OutOfMemory as u32));
    assert_eq!(bhost.memory_budget.stats().used_bytes, 32, "new 8*4B HostColumns must be charged");

    // Also verify new HostTable footprint is charged when budget has room.
    let mut thost = JitHostState::new(Arc::clone(&module)).expect("thost");
    thost.memory_budget = crate::limits::MemoryBudget::new(4096);
    let mut tback = vec![0u8; stride];
    let mut tcback = vec![0u8; cstride];
    let mut tenv = AlignedBuf::new_zeroed(32);
    tenv.as_bytes_mut()[0..8].copy_from_slice(&(tback.as_mut_ptr() as u64).to_ne_bytes());
    tenv.as_bytes_mut()[8..16].copy_from_slice(&1u64.to_ne_bytes());
    tenv.as_bytes_mut()[16..24].copy_from_slice(&(tcback.as_mut_ptr() as u64).to_ne_bytes());
    tenv.as_bytes_mut()[24..32].copy_from_slice(&1u64.to_ne_bytes());
    let tctx = 90u64;
    thost.sync.shared_cells.lock().unwrap_or_else(|e| e.into_inner()).insert(
        tctx,
        (Arc::new(AtomicU64::new(1)), Arc::new(AtomicU64::new(1)), Some(tenv)),
    );
    let (tplan, tpool_mu) = par_handles::prepare_par_handles(&mut thost, leaf_fid.0, 1, tctx)
        .expect("tprepare")
        .expect("tplan");
    let mut tc = spawn_child_host(Arc::clone(&module), Arc::clone(&thost.sync), Default::default());
    par_handles::attach_par_child(&tpool_mu, &tplan, 0..1, &mut tc).expect("tattach");
    let tid = tc.next_table_handle;
    tc.next_table_handle += 1;
    let tinst = TableInstance::new(0, None, vec![("v".into(), Type::U32)], 10);
    tc.tables.insert(tid, HostTable { separate_slots: false, instance: tinst, elem_ty: Type::U32, charged_bytes: 0 });
    tback[0..8].copy_from_slice(&tid.to_ne_bytes());
    par_handles::merge_par_child(&tpool_mu, &tplan, 0..1, &mut tc);
    let tpool = tpool_mu.into_inner().unwrap_or_else(|e| e.into_inner());
    par_handles::finish_par_handles(&mut thost, tpool).expect("tfinish");
    assert_eq!(thost.memory_budget.stats().used_bytes, 10 * (4 + 16));
}