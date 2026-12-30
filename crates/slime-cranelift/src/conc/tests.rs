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
    assert!(host.sync.lock_drop(id));
    assert!(matches!(host.lock_acquire(id), Err(TrapCode::StaleHandle)));
    assert_eq!(host.lock_release(id), Err(TrapCode::StaleHandle));
    assert!(!host.sync.lock_drop(id));
}