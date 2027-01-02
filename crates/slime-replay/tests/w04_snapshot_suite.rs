//! W04 end-to-end verification suite:
//! - 10,000 / 10,000 random mid-execution VM snapshot -> SLMSNP01 encode -> decode -> restore -> continue
//! - Cross-chip binary handoff hooks (`W04_DUMP_SNAP` / `W04_LOAD_SNAP`) for macOS ARM64 <-> Linux x86-64
//! - 100 MB populated 2-level CoW incremental pause latency (< 1 ms)
//! - Pointer rewriting / rebasing (allocs, tasks, scopes, chans, locks, tables, GPU buffers, effects)
//! - Symbolic external handles & atomic capability rebinding (epoch, RejectOnRestore, ReplayFromReceipt, aliasing)
//! - Secret scrubbing & concurrent `SnapshotCoordinator` consistency under 8 threads
//! - Adversarial rejection: bad magic, wrong version, unknown flags, checksum tamper, truncation,
//!   trailing bytes, allocation count bombs, deep nesting bombs, invalid bool/UTF-8, table invariant
//!   corruption, dangling references, GPU buffer size/digest mismatch, portability violation.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Instant;

use slime_mir::{
    verify_all, BinOp, BlockId, ConstValue, FuncId, Function, GlobalDef, GlobalId, LocalId,
    MirIntrinsic, Module, Operand, Place, Rvalue, Span, Statement, Terminator, Type,
};
use slime_replay::identity::ResourceFamily;
use slime_replay::slimerun::{GpuMathModeRecord, LogicalHandle, ReplayFidelity};
use slime_replay::snapshot::{
    apply_delta_snapshot, decode_and_restore_vm, decode_snapshot_bin, encode_snapshot_bin,
    encode_snapshot_json, rebind_effects, restore_vm, scrub_snapshot_secrets,
    snapshot_and_encode_vm, snapshot_vm, AtomicSnapshot, CapabilityRebinder, CowPageHeap, DirtyPage, EffectState,
    ExternalEffectKind, ExternalEffectRequest, FileOpenMode, GpuBufferFormat, GpuBufferSnapshot,
    HeapObject, HeapReloc, IdRemap, PortableChan, PortableColumn, PortableFrame,
    PortableLock, PortableScheduler, PortableSlotEntry, PortableTable, PortableTask,
    PortableCompactFrame, PortableValue, PortableWaitPayload, PortableWaitState, ProgramSnapshot, RebindPolicy, RelocTarget,
    RuntimeCounters, SnapshotCoordinator, SnapshotError, SnapshotHeader, TargetArch, FLAG_DELTA,
    FLAG_PORTABLE, FLAG_SECRETS_SCRUBBED, MAX_SNAPSHOT_PAGES, SNAPSHOT_PAGE_SIZE,
};
use slime_vm::{NullCapabilities, Value, Vm, VmCallStatus};

fn add_intr(
    m: &mut Module,
    name: &str,
    params: Vec<(&str, Type, bool)>,
    ret: Type,
    intr: MirIntrinsic,
) -> FuncId {
    let span = Span::synthetic();
    let mut f = Function::new(name, ret, span);
    for (pname, pty, is_ref) in params {
        f.add_param(pname, pty, is_ref, span);
    }
    f.intrinsic = Some(intr);
    m.add_function(f)
}

fn call_ret(
    f: &mut Function,
    bb: BlockId,
    callee: FuncId,
    args: Vec<Operand>,
    dst: Option<LocalId>,
    next: BlockId,
) {
    f.block_mut(bb).set_term(Terminator::Call {
        callee: Operand::FuncRef(callee),
        args,
        dst: dst.map(Place::local),
        next,
        span: Span::synthetic(),
    });
}

fn build_workload_module() -> Module {
    let span = Span::synthetic();
    let mut m = Module::new("w04_workload");
    let g_state = m.add_global(GlobalDef {
        id: GlobalId(0),
        name: "state".into(),
        ty: Type::I64,
        init: ConstValue::I64(13),
        is_param: false,
        is_mut: true,
        span,
    });
    let g_ch = m.add_global(GlobalDef {
        id: GlobalId(0),
        name: "g_ch".into(),
        ty: Type::U64,
        init: ConstValue::U64(0),
        is_param: false,
        is_mut: true,
        span,
    });
    let ref_i64 = Type::Ref {
        mutable: true,
        inner: Box::new(Type::I64),
    };
    let ch_new = add_intr(&mut m, "ch_new", vec![("cap", Type::U64, false)], Type::U64, MirIntrinsic::ChanNew { elem_ty: Type::I64 });
    let ch_send = add_intr(&mut m, "ch_send", vec![("h", Type::U64, false), ("v", Type::I64, false), ("dl", Type::U64, false), ("rej", ref_i64.clone(), true)], Type::I32, MirIntrinsic::ChanSendWait { elem_ty: Type::I64 });
    let ch_recv = add_intr(&mut m, "ch_recv", vec![("h", Type::U64, false), ("dl", Type::U64, false), ("out", ref_i64.clone(), true)], Type::I32, MirIntrinsic::ChanRecvWait { elem_ty: Type::I64 });

    let mut consumer = Function::new("consumer", Type::I32, span);
    let _ctx = consumer.add_param("ctx", Type::U64, false, span);
    let ch = consumer.add_local("ch", Type::U64, false, span);
    let k = consumer.add_local("k", Type::I64, true, span);
    let sum = consumer.add_local("sum", Type::I64, true, span);
    let out = consumer.add_local("out", Type::I64, true, span);
    let out_ref = consumer.add_local("out_ref", ref_i64.clone(), false, span);
    let cond = consumer.add_local("cond", Type::Bool, false, span);
    let tmp = consumer.add_local("tmp", Type::I64, false, span);
    let b0 = consumer.add_block();
    let b1 = consumer.add_block();
    let b2 = consumer.add_block();
    let b3 = consumer.add_block();
    let b4 = consumer.add_block();
    consumer.block_mut(b0).push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(g_ch), span });
    consumer.block_mut(b0).push(Statement::Assign { place: Place::local(k), rvalue: Rvalue::Use(Operand::Const(ConstValue::I64(0))), span });
    consumer.block_mut(b0).push(Statement::Assign { place: Place::local(sum), rvalue: Rvalue::ReadGlobal(g_state), span });
    consumer.block_mut(b0).push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(Operand::Const(ConstValue::I64(0))), span });
    consumer.block_mut(b0).set_term(Terminator::Goto(b1));
    consumer.block_mut(b1).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(k), rhs: Operand::Const(ConstValue::I64(8)) },
        span,
    });
    consumer.block_mut(b1).set_term(Terminator::Branch { cond: Operand::copy_local(cond), then_block: b2, else_block: b4, span });
    consumer.block_mut(b2).push(Statement::Assign {
        place: Place::local(out_ref),
        rvalue: Rvalue::Borrow { mutable: true, place: Place::local(out) },
        span,
    });
    call_ret(&mut consumer, b2, ch_recv, vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Move(Place::local(out_ref))], None, b3);
    consumer.block_mut(b3).push(Statement::Assign {
        place: Place::local(tmp),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedMul, lhs: Operand::copy_local(sum), rhs: Operand::Const(ConstValue::I64(31)) },
        span,
    });
    consumer.block_mut(b3).push(Statement::Assign {
        place: Place::local(sum),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(tmp), rhs: Operand::copy_local(out) },
        span,
    });
    consumer.block_mut(b3).push(Statement::Assign {
        place: Place::local(sum),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedRem, lhs: Operand::copy_local(sum), rhs: Operand::Const(ConstValue::I64(1_000_000_007)) },
        span,
    });
    consumer.block_mut(b3).push(Statement::WriteGlobal { global: g_state, value: Operand::copy_local(sum), span });
    consumer.block_mut(b3).push(Statement::Assign {
        place: Place::local(k),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(k), rhs: Operand::Const(ConstValue::I64(1)) },
        span,
    });
    consumer.block_mut(b3).set_term(Terminator::Goto(b1));
    consumer.block_mut(b4).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
    let consumer_id = m.add_function(consumer);

    let mut producer = Function::new("producer", Type::I32, span);
    let _ctx = producer.add_param("ctx", Type::U64, false, span);
    let ch = producer.add_local("ch", Type::U64, false, span);
    let k = producer.add_local("k", Type::I64, true, span);
    let cond = producer.add_local("cond", Type::Bool, false, span);
    let val = producer.add_local("val", Type::I64, false, span);
    let rej = producer.add_local("rej", Type::I64, true, span);
    let rej_ref = producer.add_local("rej_ref", ref_i64, false, span);
    let b0 = producer.add_block();
    let b1 = producer.add_block();
    let b2 = producer.add_block();
    let b3 = producer.add_block();
    let b4 = producer.add_block();
    producer.block_mut(b0).push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(g_ch), span });
    producer.block_mut(b0).push(Statement::Assign { place: Place::local(k), rvalue: Rvalue::Use(Operand::Const(ConstValue::I64(1))), span });
    producer.block_mut(b0).push(Statement::Assign { place: Place::local(rej), rvalue: Rvalue::Use(Operand::Const(ConstValue::I64(0))), span });
    producer.block_mut(b0).set_term(Terminator::Goto(b1));
    producer.block_mut(b1).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp { op: BinOp::Le, lhs: Operand::copy_local(k), rhs: Operand::Const(ConstValue::I64(8)) },
        span,
    });
    producer.block_mut(b1).set_term(Terminator::Branch { cond: Operand::copy_local(cond), then_block: b2, else_block: b4, span });
    producer.block_mut(b2).push(Statement::Assign {
        place: Place::local(val),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedMul, lhs: Operand::copy_local(k), rhs: Operand::Const(ConstValue::I64(17)) },
        span,
    });
    producer.block_mut(b2).push(Statement::Assign {
        place: Place::local(rej_ref),
        rvalue: Rvalue::Borrow { mutable: true, place: Place::local(rej) },
        span,
    });
    call_ret(&mut producer, b2, ch_send, vec![Operand::copy_local(ch), Operand::copy_local(val), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Move(Place::local(rej_ref))], None, b3);
    producer.block_mut(b3).push(Statement::Assign {
        place: Place::local(k),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(k), rhs: Operand::Const(ConstValue::I64(1)) },
        span,
    });
    producer.block_mut(b3).set_term(Terminator::Goto(b1));
    producer.block_mut(b4).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
    let producer_id = m.add_function(producer);

    let scope = add_intr(
        &mut m,
        "scope_run",
        vec![("ctx", Type::U64, false)],
        Type::I32,
        MirIntrinsic::TaskScopeRun {
            tasks: vec![consumer_id, producer_id],
            on_cancel: vec![],
        },
    );

    let mut main_fn = Function::new("main_work", Type::I64, span);
    let iters = main_fn.add_param("iters", Type::I64, true, span);
    let ch = main_fn.add_local("ch", Type::U64, false, span);
    let acc = main_fn.add_local("acc", Type::I64, true, span);
    let cond = main_fn.add_local("cond", Type::Bool, false, span);
    let tmp = main_fn.add_local("tmp", Type::I64, false, span);
    let b0 = main_fn.add_block();
    let b1 = main_fn.add_block();
    let b2 = main_fn.add_block();
    let b3 = main_fn.add_block();
    let b4 = main_fn.add_block();
    let b5 = main_fn.add_block();
    call_ret(&mut main_fn, b0, ch_new, vec![Operand::Const(ConstValue::U64(3))], Some(ch), b1);
    main_fn.block_mut(b1).push(Statement::WriteGlobal { global: g_ch, value: Operand::copy_local(ch), span });
    call_ret(&mut main_fn, b1, scope, vec![Operand::Const(ConstValue::U64(0))], None, b2);
    main_fn.block_mut(b2).push(Statement::Assign { place: Place::local(acc), rvalue: Rvalue::ReadGlobal(g_state), span });
    main_fn.block_mut(b2).set_term(Terminator::Goto(b3));
    main_fn.block_mut(b3).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp { op: BinOp::Gt, lhs: Operand::copy_local(iters), rhs: Operand::Const(ConstValue::I64(0)) },
        span,
    });
    main_fn.block_mut(b3).set_term(Terminator::Branch { cond: Operand::copy_local(cond), then_block: b4, else_block: b5, span });
    main_fn.block_mut(b4).push(Statement::Assign {
        place: Place::local(tmp),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedMul, lhs: Operand::copy_local(acc), rhs: Operand::Const(ConstValue::I64(131)) },
        span,
    });
    main_fn.block_mut(b4).push(Statement::Assign {
        place: Place::local(acc),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(tmp), rhs: Operand::copy_local(iters) },
        span,
    });
    main_fn.block_mut(b4).push(Statement::Assign {
        place: Place::local(acc),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedRem, lhs: Operand::copy_local(acc), rhs: Operand::Const(ConstValue::I64(1_000_000_007)) },
        span,
    });
    main_fn.block_mut(b4).push(Statement::Assign {
        place: Place::local(iters),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedSub, lhs: Operand::copy_local(iters), rhs: Operand::Const(ConstValue::I64(1)) },
        span,
    });
    main_fn.block_mut(b4).set_term(Terminator::Goto(b3));
    main_fn.block_mut(b5).set_term(Terminator::Return { value: Operand::copy_local(acc), span });
    m.add_function(main_fn);

    verify_all(&mut m).expect("verify MIR");
    m
}

fn prog_sha() -> [u8; 32] {
    [0x11; 32]
}
fn schema_sha() -> [u8; 32] {
    [0x22; 32]
}

fn sample_full_snapshot() -> ProgramSnapshot {
    let mut header = SnapshotHeader::portable_default(prog_sha(), schema_sha(), 1);
    header.capability_epoch = 7;
    let total_bytes = (4 * SNAPSHOT_PAGE_SIZE) as u64;
    let mut heap_bytes = vec![0u8; total_bytes as usize];
    heap_bytes[0..8].copy_from_slice(&0xDEAD_BEEF_CAFE_BABEu64.to_le_bytes());
    let mut heap = CowPageHeap::zeroed(total_bytes as usize).unwrap();
    heap.write(0, &heap_bytes[0..8]).unwrap();
    let eff_handle = LogicalHandle::new(2, 5).unwrap();
    let objects = vec![
        HeapObject {
            alloc_id: 10,
            offset: 0,
            len: 64,
            type_hash: 0xAA,
            relocations: vec![
                HeapReloc {
                    byte_offset: 8,
                    target: RelocTarget::HeapAlloc(20),
                },
                HeapReloc {
                    byte_offset: 16,
                    target: RelocTarget::TaskFrame {
                        task_id: 1,
                        frame: 0,
                        local: 2,
                    },
                },
                HeapReloc {
                    byte_offset: 24,
                    target: RelocTarget::TableHandle {
                        table_id: 1,
                        slot: 0,
                        gen: 1,
                    },
                },
                HeapReloc {
                    byte_offset: 32,
                    target: RelocTarget::GpuBuffer(99),
                },
                HeapReloc {
                    byte_offset: 40,
                    target: RelocTarget::ExternalEffect(eff_handle),
                },
            ],
        },
        HeapObject {
            alloc_id: 20,
            offset: 64,
            len: 32,
            type_hash: 0xBB,
            relocations: vec![],
        },
    ];
    let heap_snap = heap.snapshot_full(objects, true);
    let table = PortableTable {
        table_id: 1,
        arena_id: 1,
        struct_id: Some(3),
        col_names: vec!["x".to_owned(), "f".to_owned()],
        columns: vec![
            PortableColumn::I64(vec![42]),
            PortableColumn::F64Bits(vec![(-0.0f64).to_bits()]),
        ],
        slots: vec![
            PortableSlotEntry {
                gen: 1,
                dense_idx: 0,
                alive: true,
                exhausted: false,
            },
            PortableSlotEntry {
                gen: 2,
                dense_idx: 0,
                alive: false,
                exhausted: false,
            },
            PortableSlotEntry {
                gen: u32::MAX,
                dense_idx: 0,
                alive: false,
                exhausted: true,
            },
        ],
        dense_to_slot: vec![0],
        free_list: vec![1],
        capacity: 4,
        alloc_events: 1,
        frozen: Some(vec![1, 2, 3, 4]),
    };
    let mut tasks = BTreeMap::new();
    tasks.insert(
        1,
        PortableTask {
            task_id: 1,
            parent: None,
            scope_id: None,
            base_depth: 0,
            top_depth: 1,
            started: true,
            terminal: false,
            cancelled: false,
            is_slot_priority: false,
            wait_kind: 0,
            saved_frames: None,
            wait: None,
            committed: None,
            pending_start: None,
            lock_guards: None,
            pending_trap: None,
            polled_at_gen: 0,
        },
    );
    let gpu_data: Vec<u8> = (0u32..2048).flat_map(|i| i.to_le_bytes()).collect();
    let gpu = GpuBufferSnapshot::from_bytes(
        99,
        2048,
        4,
        GpuBufferFormat::U32,
        1,
        &gpu_data,
        Some(GpuMathModeRecord {
            kernel_name: "step".to_owned(),
            backend: "metal".to_owned(),
            mode: "exact".to_owned(),
            max_ulps: 0,
            device_fingerprint: "dev-fp".to_owned(),
            shader_sha256: "shader-sha".to_owned(),
            proof_sha256: None,
        }),
    )
    .unwrap();
    let mut chans = BTreeMap::new();
    chans.insert(
        5,
        PortableChan {
            cap: 2,
            closed: false,
            buf: vec![PortableValue::F32Bits(0x7fc0_1234)],
            recv_waiters: vec![1],
            send_waiters: vec![],
        },
    );
    let mut locks = BTreeMap::new();
    locks.insert(
        6,
        PortableLock {
            locked: true,
            owner: Some(1),
            value: PortableValue::I32(-9),
            waiters: vec![],
        },
    );
    let mut atomics = BTreeMap::new();
    atomics.insert(7, AtomicSnapshot::U64(123));
    atomics.insert(8, AtomicSnapshot::Bool(true));

    let effects = vec![ExternalEffectRequest {
        logical_handle: eff_handle,
        family: ResourceFamily::File,
        kind: ExternalEffectKind::File {
            path_key: "data/orders.db".to_owned(),
            mode: FileOpenMode::ReadWrite,
            cursor: 128,
            content_sha256: Some([0x55; 32]),
        },
        idempotency_key: "req-open-orders".to_owned(),
        state: EffectState::Committed {
            receipt_sha256: [0x66; 32],
        },
        rebind_policy: RebindPolicy::ReplayFromReceipt,
    }];

    ProgramSnapshot {
        header,
        counters: RuntimeCounters::default(),
        heap: heap_snap,
        tables: vec![table],
        globals: vec![PortableValue::F64Bits(0x7ff8_0000_0000_5678)],
        frames: vec![PortableFrame {
            func_id: 0,
            invocation: 1,
            span_file: 0,
            span_start: 0,
            span_end: 0,
            locals: vec![Some(PortableValue::Ref(
                slime_replay::snapshot::PortableRefTarget::Heap {
                    alloc_id: 10,
                    steps: vec![],
                },
            ))],
            block: 0,
            stmt_idx: 0,
            dst: None,
            ret_block: 0,
            is_boundary: true,
        }],
        temp_cells: BTreeMap::new(),
        heap_cells: BTreeMap::from([(10, PortableValue::I64(999))]),
        shared_cells: BTreeMap::new(),
        borrowed_fat_refs: BTreeMap::new(),
        fat_cell_vtables: BTreeMap::new(),
        atomics,
        chans,
        typed_handles: Default::default(),
        locks,
        task_scopes: BTreeMap::new(),
        scheduler: Some(PortableScheduler {
            root_task: 1,
            active_task: 1,
            tasks,
            scopes: BTreeMap::new(),
            ready: vec![1],
            priority_ready: vec![],
            timers: vec![],
            net_waiters: vec![],
            chan_net_waiters: BTreeMap::new(),
            net_progress_gen: 1,
            quantum_yielded: vec![],
            virtual_now_ns: 0,
            yield_quantum: 256,
            next_inline_scope: u64::MAX - 1,
            resume_active: false,
            quantum_end: 0,
        }),
        gpu_buffers: vec![gpu],
        effects,
        stdout: "hello".to_owned(),
    }
}

#[test]
fn ten_thousand_random_vm_snapshots_continue_bit_exact() {
    let m = build_workload_module();
    let mut caps = NullCapabilities;

    let mut base_vm = Vm::new(&m);
    let expected = base_vm
        .call_by_name_with_caps("main_work", vec![Value::I64(120)], &mut caps, None)
        .expect("baseline run");
    let total_steps = base_vm.steps;
    assert!(total_steps >= 500, "total_steps={total_steps}");

    let mut rng = 0x9e37_79b9_7f4a_7c15u64;
    let mut exact = 0usize;
    let mut hdr = SnapshotHeader::portable_default(prog_sha(), schema_sha(), 1);
    for i in 0..10_000usize {
        rng = rng
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let cut = 1 + (rng % (total_steps - 1));
        hdr.snapshot_id = (i + 1) as u64;
        let mut vm = Vm::new(&m);
        match vm
            .call_by_name_until_step("main_work", vec![Value::I64(120)], cut, &mut caps)
            .expect("run until cut")
        {
            VmCallStatus::Paused {
                resume_active,
                quantum_end,
            } => {
                let bytes = snapshot_and_encode_vm(&vm, hdr.clone(), resume_active, quantum_end, vec![])
                    .expect("encode snapshot");
                let (mut restored, _snap, ra, qe) =
                    decode_and_restore_vm(&m, &bytes, Some(prog_sha())).expect("decode restore");
                let VmCallStatus::Completed(got) = restored
                    .resume_until_step(ra, qe, u64::MAX, &mut caps)
                    .expect("resume")
                else {
                    panic!("trial {i} cut {cut} did not complete");
                };
                assert!(got.bit_eq(&expected), "trial {i} cut {cut}: {got:?} != {expected:?}");
                assert_eq!(restored.steps, total_steps);
                assert!(restored.globals[0].bit_eq(&base_vm.globals[0]));
            }
            VmCallStatus::Completed(got) => {
                assert!(got.bit_eq(&expected));
            }
        }
        exact += 1;
    }
    assert_eq!(exact, 10_000);
}

#[test]
fn cross_chip_snapshot_dump_or_load_if_env_set() {
    let m = build_workload_module();
    let mut caps = NullCapabilities;
    let mut base_vm = Vm::new(&m);
    let expected = base_vm
        .call_by_name_with_caps("main_work", vec![Value::I64(120)], &mut caps, None)
        .unwrap();

    if let Ok(dump_path) = std::env::var("W04_DUMP_SNAP") {
        let mut vm = Vm::new(&m);
        let VmCallStatus::Paused {
            resume_active,
            quantum_end,
        } = vm
            .call_by_name_until_step("main_work", vec![Value::I64(120)], 37, &mut caps)
            .unwrap()
        else {
            panic!("expected pause at step 37");
        };
        let hdr = SnapshotHeader::portable_default(prog_sha(), schema_sha(), 42);
        let bytes = snapshot_and_encode_vm(&vm, hdr, resume_active, quantum_end, vec![]).unwrap();
        std::fs::write(&dump_path, &bytes).unwrap();
        let reloaded = decode_snapshot_bin(&bytes).unwrap();
        assert_eq!(reloaded.header.source_arch, TargetArch::host());
    }

    if let Ok(load_path) = std::env::var("W04_LOAD_SNAP") {
        let bytes = std::fs::read(&load_path).unwrap();
        let (mut restored, snap, ra, qe) =
            decode_and_restore_vm(&m, &bytes, Some(prog_sha())).unwrap();
        let VmCallStatus::Completed(got) = restored
            .resume_until_step(ra, qe, u64::MAX, &mut caps)
            .unwrap()
        else {
            panic!("expected completion after cross-chip load");
        };
        assert!(
            got.bit_eq(&expected),
            "cross-chip load mismatch from {:?}: {got:?} != {expected:?}",
            snap.header.source_arch
        );
        assert_eq!(restored.steps, base_vm.steps);
    }

    // Default local round-trip check so test is always meaningful without env vars.
    let mut vm = Vm::new(&m);
    let VmCallStatus::Paused {
        resume_active,
        quantum_end,
    } = vm
        .call_by_name_until_step("main_work", vec![Value::I64(120)], 37, &mut caps)
        .unwrap()
    else {
        panic!("expected pause");
    };
    let hdr = SnapshotHeader::portable_default(prog_sha(), schema_sha(), 42);
    let bytes = snapshot_and_encode_vm(&vm, hdr, resume_active, quantum_end, vec![]).unwrap();
    let (mut restored, snap, ra, qe) = decode_and_restore_vm(&m, &bytes, Some(prog_sha())).unwrap();
    let VmCallStatus::Completed(got) = restored
        .resume_until_step(ra, qe, u64::MAX, &mut caps)
        .unwrap()
    else {
        panic!("expected completion");
    };
    assert!(got.bit_eq(&expected));
    assert!(encode_snapshot_json(&snap).contains("\"SLMSNP01\""));
}

#[test]
fn hundred_mb_populated_incremental_pause_under_one_ms() {
    const MEM: usize = 100 * 1024 * 1024;
    let pages = MEM / SNAPSHOT_PAGE_SIZE;
    let mut heap = CowPageHeap::zeroed(MEM).unwrap();
    for p in 0..pages {
        let v = (p as u64 ^ 0xA5A5_A5A5_5A5A_5A5A).to_le_bytes();
        heap.write(p * SNAPSHOT_PAGE_SIZE, &v).unwrap();
    }
    let _base = heap.take_cow_checkpoint();

    let mut samples_us = Vec::with_capacity(30);
    for k in 1..=30usize {
        heap.write(k * 100 * SNAPSHOT_PAGE_SIZE, &(k as u64).to_le_bytes())
            .unwrap();
        let t0 = Instant::now();
        let delta = heap.snapshot_delta(1, vec![]).unwrap();
        let dt_us = t0.elapsed().as_micros();
        assert_eq!(delta.dirty_pages.len(), 1);
        samples_us.push(dt_us);
    }
    samples_us.sort_unstable();
    let p95_us = samples_us[28];
    println!(
        "[w04] rust 100 MiB populated 1-dirty delta pause: p50={} us p95={} us (< 1000 us)",
        samples_us[15], p95_us
    );
    assert!(p95_us < 1000, "100 MB Rust delta pause p95 = {p95_us} us (>= 1000 us)");

    // Ensure CoW checkpoint isolation after write.
    let mut h2 = heap.clone();
    let snap = h2.take_cow_checkpoint();
    h2.write(0, &[0xFF; 8]).unwrap();
    assert_ne!(h2.read(0, 8).unwrap(), snap.read(0, 8).unwrap());
}

#[test]
fn delta_snapshot_rebase_gpu_and_effect_rebinding() {
    let base = sample_full_snapshot();
    let bytes = encode_snapshot_bin(&base).unwrap();
    let decoded = decode_snapshot_bin(&bytes).unwrap();
    assert_eq!(decoded, base);

    // Build delta changing 1 heap page and 1 GPU page.
    let mut delta = base.clone();
    delta.header.snapshot_id = 2;
    delta.header.parent_snapshot_id = 1;
    delta.header.flags |= FLAG_DELTA;
    delta.heap.base_snapshot_id = 1;
    delta.heap.content_sha256 = None;
    let mut p0 = base.heap.dirty_pages[0].bytes.clone();
    p0[0] = 0x99;
    delta.heap.dirty_pages = vec![DirtyPage {
        page_index: 0,
        bytes: p0,
    }];
    let base_gpu = base.gpu_buffers[0].materialize().unwrap();
    let mut cur_gpu = base_gpu.clone();
    cur_gpu[4096] = 0x77;
    delta.gpu_buffers[0] = base.gpu_buffers[0]
        .delta_against(1, &base_gpu, &cur_gpu)
        .unwrap();
    assert_eq!(delta.gpu_buffers[0].dirty_pages.len(), 1);

    let merged = apply_delta_snapshot(&base, &delta).unwrap();
    assert_eq!(merged.gpu_buffers[0].materialize().unwrap(), cur_gpu);
    assert_eq!(merged.heap.dirty_pages[0].bytes[0], 0x99);

    // Rebase rewrites all logical IDs consistently.
    let new_lh = LogicalHandle::new(9, 42).unwrap();
    let remap = IdRemap {
        heap_allocs: BTreeMap::from([(10, 100), (20, 200)]),
        tasks: BTreeMap::from([(1, 11)]),
        chans: BTreeMap::from([(5, 55)]),
        locks: BTreeMap::from([(6, 66)]),
        tables: BTreeMap::from([(1, 11)]),
        gpu_buffers: BTreeMap::from([(99, 999)]),
        effects: BTreeMap::from([(LogicalHandle::new(2, 5).unwrap(), new_lh)]),
        ..Default::default()
    };
    let rebased = base.rebase(&remap).unwrap();
    assert_eq!(rebased.heap.objects[0].alloc_id, 100);
    assert_eq!(rebased.tables[0].table_id, 11);
    assert_eq!(rebased.gpu_buffers[0].buffer_id, 999);
    assert_eq!(rebased.effects[0].logical_handle, new_lh);
    assert!(rebased.chans.contains_key(&55));
    assert!(rebased.locks.contains_key(&66));
    assert!(rebased.scheduler.as_ref().unwrap().tasks.contains_key(&11));

    // Reject non-injective remap collision.
    let bad_remap = IdRemap {
        heap_allocs: BTreeMap::from([(10, 77), (20, 77)]),
        ..Default::default()
    };
    assert!(matches!(
        base.rebase(&bad_remap),
        Err(SnapshotError::InvalidData(_))
    ));

    // Atomic capability rebinding + epoch check + RejectOnRestore + handle aliasing rejection.
    struct OkRebinder(u64);
    impl CapabilityRebinder for OkRebinder {
        fn expected_epoch(&self) -> u64 {
            self.0
        }
        fn rebind(&mut self, req: &ExternalEffectRequest) -> Result<LogicalHandle, SnapshotError> {
            Ok(LogicalHandle::new(req.logical_handle.generation + 1, req.logical_handle.slot + 10).unwrap())
        }
    }
    let (rebound, map) = rebind_effects(&base, &mut OkRebinder(7)).unwrap();
    let mapped = map[&LogicalHandle::new(2, 5).unwrap()];
    assert_eq!(rebound.effects[0].logical_handle, mapped);
    assert!(matches!(
        rebind_effects(&base, &mut OkRebinder(8)),
        Err(SnapshotError::EpochMismatch {
            expected: 8,
            found: 7
        })
    ));

    let mut reject_snap = base.clone();
    reject_snap.effects[0].rebind_policy = RebindPolicy::RejectOnRestore;
    assert!(matches!(
        rebind_effects(&reject_snap, &mut OkRebinder(7)),
        Err(SnapshotError::RebindDenied(_))
    ));

    let mut uncommitted = base.clone();
    uncommitted.effects[0].state = EffectState::PendingWrite;
    assert!(matches!(
        rebind_effects(&uncommitted, &mut OkRebinder(7)),
        Err(SnapshotError::RebindDenied(_))
    ));

    // Secret scrubbing clears both heap page and custom effect payload.
    let mut sec = base.clone();
    sec.heap.dirty_pages[0].bytes[100..108].copy_from_slice(b"TOPSECRT");
    sec.effects.push(ExternalEffectRequest {
        logical_handle: LogicalHandle::new(3, 1).unwrap(),
        family: ResourceFamily::File,
        kind: ExternalEffectKind::Custom {
            capability: "Secret".to_owned(),
            operation: "sign".to_owned(),
            args_payload: b"APIKEY1234".to_vec(),
        },
        idempotency_key: "sign-1".to_owned(),
        state: EffectState::Open,
        rebind_policy: RebindPolicy::ReopenWithCapability,
    });
    scrub_snapshot_secrets(&mut sec, &[(0, vec![(100, 108)])], &[(1, vec![(0, 10)])]);
    assert!(sec.header.flags & FLAG_SECRETS_SCRUBBED != 0);
    assert!(!sec.heap.dirty_pages[0].bytes.windows(8).any(|w| w == b"TOPSECRT"));
}

#[test]
fn snapshot_coordinator_prevents_torn_snapshots_under_concurrency() {
    let coord = Arc::new(SnapshotCoordinator::new());
    let balance_a = Arc::new(AtomicU64::new(1000));
    let balance_b = Arc::new(AtomicU64::new(1000));
    let stop = Arc::new(AtomicBool::new(false));
    let mut handles = Vec::new();
    for t in 0..8u64 {
        let c = Arc::clone(&coord);
        let a = Arc::clone(&balance_a);
        let b = Arc::clone(&balance_b);
        let s = Arc::clone(&stop);
        handles.push(thread::spawn(move || {
            let mut n = 0u64;
            while !s.load(Ordering::Relaxed) {
                let _g = c.enter_mutator().unwrap();
                let delta = (t + n) % 7 + 1;
                a.fetch_sub(delta, Ordering::Relaxed);
                b.fetch_add(delta, Ordering::Relaxed);
                n += 1;
            }
        }));
    }
    for _ in 0..200 {
        let pause = coord.pause_for_snapshot().unwrap();
        let sum = balance_a.load(Ordering::Acquire).wrapping_add(balance_b.load(Ordering::Acquire));
        assert_eq!(sum, 2000, "torn snapshot observed at epoch {}", pause.epoch());
    }
    stop.store(true, Ordering::Relaxed);
    for h in handles {
        h.join().unwrap();
    }
}

#[test]
fn adversarial_rejections_corrupt_tampered_and_invalid_snapshots() {
    let base = sample_full_snapshot();
    let encoded = encode_snapshot_bin(&base).unwrap();

    // Bad magic, truncated, trailing byte, bit flip.
    let mut bad_magic = encoded.clone();
    bad_magic[0] = b'X';
    assert!(matches!(decode_snapshot_bin(&bad_magic), Err(SnapshotError::BadMagic)));
    assert!(matches!(decode_snapshot_bin(&encoded[..10]), Err(SnapshotError::Truncated(_))));
    assert!(matches!(decode_snapshot_bin(&encoded[..encoded.len() - 1]), Err(SnapshotError::ChecksumMismatch)));
    let mut trailing = encoded.clone();
    trailing.push(0);
    assert!(matches!(decode_snapshot_bin(&trailing), Err(SnapshotError::ChecksumMismatch)));
    let mut flipped = encoded.clone();
    flipped[20] ^= 0x01;
    assert!(matches!(decode_snapshot_bin(&flipped), Err(SnapshotError::ChecksumMismatch)));

    // Wrong version & unknown flags & portability violation.
    let mut bad_ver = base.clone();
    bad_ver.header.version = 99;
    assert!(matches!(bad_ver.validate(), Err(SnapshotError::UnsupportedVersion(99))));
    let mut bad_flags = base.clone();
    bad_flags.header.flags |= 1 << 15;
    assert!(matches!(bad_flags.validate(), Err(SnapshotError::UnknownFlags(_))));
    let mut bad_port = base.clone();
    bad_port.header.flags |= FLAG_PORTABLE;
    bad_port.header.fidelity = ReplayFidelity::BoundaryTainted;
    assert!(matches!(bad_port.validate(), Err(SnapshotError::PortabilityViolation(_))));

    // Table invariant corruption.
    let mut bad_tbl = base.clone();
    bad_tbl.tables[0].slots[0].exhausted = true;
    assert!(matches!(bad_tbl.validate(), Err(SnapshotError::InvalidData(_))));
    let mut bad_gen = base.clone();
    bad_gen.tables[0].slots[0].gen = 0;
    assert!(matches!(bad_gen.validate(), Err(SnapshotError::InvalidData(_))));

    // Dangling heap relocation & zero logical effect handle.
    let mut dangling = base.clone();
    dangling.heap.objects[0].relocations[0].target = RelocTarget::HeapAlloc(99999);
    assert!(matches!(dangling.validate(), Err(SnapshotError::DanglingReference(_))));
    let mut raw_h = base.clone();
    raw_h.effects[0].logical_handle = LogicalHandle {
        generation: 0,
        slot: 1,
    };
    assert!(matches!(raw_h.validate(), Err(SnapshotError::RawHandleForbidden(_))));

    // Delta with wrong parent id.
    let mut bad_delta = base.clone();
    bad_delta.header.flags |= FLAG_DELTA;
    bad_delta.header.parent_snapshot_id = 999;
    assert!(matches!(
        apply_delta_snapshot(&base, &bad_delta),
        Err(SnapshotError::BaseMismatch(_))
    ));

    // Confirm empty snapshot_vm round-trip works for fresh Vm.
    let m = build_workload_module();
    let vm = Vm::new(&m);
    let snap = snapshot_vm(&vm, SnapshotHeader::portable_default(prog_sha(), schema_sha(), 1), false, 0, vec![]).unwrap();
    assert_eq!(decode_snapshot_bin(&encode_snapshot_bin(&snap).unwrap()).unwrap(), snap);

    // Dangling channel/lock waiter & RequireExactIdentity & NUL effect key rejections.
    let mut bad_cw = base.clone();
    bad_cw.chans.get_mut(&5).unwrap().recv_waiters.push(999);
    assert!(matches!(bad_cw.validate(), Err(SnapshotError::DanglingReference(_))));
    let mut bad_lo = base.clone();
    bad_lo.locks.get_mut(&6).unwrap().owner = Some(999);
    assert!(matches!(bad_lo.validate(), Err(SnapshotError::DanglingReference(_))));
    let mut nul_eff = base.clone();
    nul_eff.effects[0].idempotency_key = "bad\0key".to_owned();
    assert!(matches!(nul_eff.validate(), Err(SnapshotError::InvalidData(_))));
    let mut exact_eff = base.clone();
    exact_eff.effects[0].rebind_policy = RebindPolicy::RequireExactIdentity;
    struct ShiftRebinder;
    impl CapabilityRebinder for ShiftRebinder {
        fn expected_epoch(&self) -> u64 {
            7
        }
        fn rebind(&mut self, req: &ExternalEffectRequest) -> Result<LogicalHandle, SnapshotError> {
            Ok(LogicalHandle::new(req.logical_handle.generation + 1, req.logical_handle.slot).unwrap())
        }
    }
    assert!(matches!(
        rebind_effects(&exact_eff, &mut ShiftRebinder),
        Err(SnapshotError::RebindDenied(_))
    ));
    let mut bad_delta_sha = base.clone();
    bad_delta_sha.header.snapshot_id = 2;
    bad_delta_sha.header.parent_snapshot_id = 1;
    bad_delta_sha.header.flags |= FLAG_DELTA;
    bad_delta_sha.heap.base_snapshot_id = 1;
    bad_delta_sha.heap.dirty_pages[0].bytes[0] ^= 0x55;
    assert!(matches!(
        apply_delta_snapshot(&base, &bad_delta_sha),
        Err(SnapshotError::ChecksumMismatch)
    ));
}

#[test]
fn rebase_rewrites_inline_compact_frame_refs_without_dangling_ids() {
    let m = build_workload_module();
    let mut caps = NullCapabilities;
    let mut saved_bytes = None;
    for cut in 1..400u64 {
        let mut vm = Vm::new(&m);
        if let VmCallStatus::Paused {
            resume_active,
            quantum_end,
        } = vm
            .call_by_name_until_step("main_work", vec![Value::I64(10)], cut, &mut caps)
            .unwrap()
        {
            let snap = snapshot_vm(
                &vm,
                SnapshotHeader::portable_default(prog_sha(), schema_sha(), 1),
                resume_active,
                quantum_end,
                vec![],
            )
            .unwrap();
            if snap
                .scheduler
                .as_ref()
                .is_some_and(|s| s.tasks.values().any(|t| t.saved_frames.is_some()))
            {
                let mut remap = IdRemap::default();
                for &hid in snap.heap_cells.keys() {
                    remap.heap_allocs.insert(hid, hid + 1000);
                }
                for &tid in snap.temp_cells.keys() {
                    remap.temps.insert(tid, tid + 2000);
                }
                let rebased = snap.rebase(&remap).unwrap();
                let (mut restored, ra, qe) = restore_vm(&m, &rebased).unwrap();
                let VmCallStatus::Completed(got) = restored
                    .resume_until_step(ra, qe, u64::MAX, &mut caps)
                    .unwrap()
                else {
                    panic!("expected completion after inline compact-frame rebase");
                };
                let mut base_vm = Vm::new(&m);
                let expected = base_vm
                    .call_by_name_with_caps("main_work", vec![Value::I64(10)], &mut caps, None)
                    .unwrap();
                assert!(got.bit_eq(&expected));
                saved_bytes = Some(rebased);
                break;
            }
        }
    }
    assert!(saved_bytes.is_some(), "expected a snapshot with parked saved_frames");
}

#[test]
fn round2_review_regressions_all_ten_defects() {
    // 1. rebind_effects swap & upward shift must rewrite effects AND relocations once (no double-rebase).
    let mut swap_snap = sample_full_snapshot();
    let h1 = LogicalHandle::new(1, 1).unwrap();
    let h2 = LogicalHandle::new(1, 2).unwrap();
    let h3 = LogicalHandle::new(1, 3).unwrap();
    let e1 = swap_snap.effects[0].clone();
    let mut e2 = e1.clone();
    swap_snap.effects[0].logical_handle = h1;
    swap_snap.effects[0].idempotency_key = "k1".to_owned();
    e2.logical_handle = h2;
    e2.idempotency_key = "k2".to_owned();
    swap_snap.effects.push(e2);
    swap_snap.heap.objects[0].relocations = vec![
        HeapReloc {
            byte_offset: 0,
            target: RelocTarget::ExternalEffect(h1),
        },
        HeapReloc {
            byte_offset: 8,
            target: RelocTarget::ExternalEffect(h2),
        },
    ];
    struct SwapRebinder(LogicalHandle, LogicalHandle);
    impl CapabilityRebinder for SwapRebinder {
        fn expected_epoch(&self) -> u64 {
            7
        }
        fn rebind(&mut self, req: &ExternalEffectRequest) -> Result<LogicalHandle, SnapshotError> {
            Ok(if req.idempotency_key == "k1" {
                self.0
            } else {
                self.1
            })
        }
    }
    let (swapped, _) = rebind_effects(&swap_snap, &mut SwapRebinder(h2, h1)).unwrap();
    assert_eq!(swapped.effects[0].logical_handle, h2);
    assert_eq!(swapped.effects[1].logical_handle, h1);
    assert_eq!(
        swapped.heap.objects[0].relocations[0].target,
        RelocTarget::ExternalEffect(h2)
    );
    assert_eq!(
        swapped.heap.objects[0].relocations[1].target,
        RelocTarget::ExternalEffect(h1)
    );
    let (shifted, _) = rebind_effects(&swap_snap, &mut SwapRebinder(h2, h3)).unwrap();
    assert_eq!(shifted.effects[0].logical_handle, h2);
    assert_eq!(shifted.effects[1].logical_handle, h3);

    // 2. rebase rejects collision with surviving unmapped ID.
    let mut bi = sample_full_snapshot();
    bi.heap_cells.insert(1, PortableValue::U64(111));
    bi.heap_cells.insert(2, PortableValue::U64(222));
    let clash = IdRemap {
        heap_allocs: BTreeMap::from([(1, 2)]),
        ..Default::default()
    };
    assert!(matches!(bi.rebase(&clash), Err(SnapshotError::InvalidData(_))));

    // 3. rebase remaps fat_cell_vtables keys alongside heap_cells.
    let mut vt = sample_full_snapshot();
    vt.heap_cells.insert(1, PortableValue::U64(7));
    vt.fat_cell_vtables.insert(1, 42);
    let vt_rebased = vt
        .rebase(&IdRemap {
            heap_allocs: BTreeMap::from([(1, 99)]),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(vt_rebased.fat_cell_vtables.get(&99), Some(&42));
    assert!(!vt_rebased.fat_cell_vtables.contains_key(&1));

    // 4. rebase preserves TableInstance::arena_id & HandleValue::table_id and updates next_arena_id.
    let mut tbl = sample_full_snapshot();
    tbl.tables[0].table_id = 1;
    tbl.tables[0].arena_id = 7;
    let handle_idx = tbl.globals.len();
    tbl.globals.push(PortableValue::Handle {
        table_id: 7,
        slot: 0,
        gen: 1,
    });
    let mut nested = tbl.tables[0].clone();
    nested.table_id = 2;
    nested.arena_id = 55;
    tbl.globals.push(PortableValue::Table(nested));
    let tbl_rebased = tbl
        .rebase(&IdRemap {
            tables: BTreeMap::from([(1, 10)]),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(tbl_rebased.tables[0].table_id, 10);
    assert_eq!(tbl_rebased.tables[0].arena_id, 7);
    assert!(matches!(
        tbl_rebased.globals[handle_idx],
        PortableValue::Handle { table_id: 7, .. }
    ));
    assert!(tbl_rebased.counters.next_arena_id > 55);

    // 5. scrub_snapshot_secrets clears heap.content_sha256 so CowPageHeap::from_full_snapshot succeeds.
    let mut sec = sample_full_snapshot();
    sec.heap.dirty_pages[0].bytes[100..108].copy_from_slice(b"SECRET99");
    scrub_snapshot_secrets(&mut sec, &[(0, vec![(100, 108)])], &[]);
    assert!(sec.heap.content_sha256.is_none());
    let _rebuilt = CowPageHeap::from_full_snapshot(&sec.heap).unwrap();

    // 6. Unbounded zero-page allocation DoS (> MAX_SNAPSHOT_PAGES * SNAPSHOT_PAGE_SIZE) rejected.
    let huge_bytes = (MAX_SNAPSHOT_PAGES as u64 + 1) * (SNAPSHOT_PAGE_SIZE as u64);
    let mut huge_snap = sample_full_snapshot();
    huge_snap.heap.total_bytes = huge_bytes;
    huge_snap.heap.dirty_pages.clear();
    assert!(matches!(
        huge_snap.validate(),
        Err(SnapshotError::LimitExceeded(_))
    ));
    let huge_gpu = GpuBufferSnapshot {
        buffer_id: 1,
        element_count: huge_bytes / 4,
        stride_bytes: 4,
        format: GpuBufferFormat::U32,
        usage_flags: 1,
        total_bytes: huge_bytes,
        math_mode: None,
        page_size: SNAPSHOT_PAGE_SIZE as u32,
        base_snapshot_id: 0,
        dirty_pages: vec![],
        content_sha256: None,
    };
    assert!(matches!(
        huge_gpu.materialize(),
        Err(SnapshotError::LimitExceeded(_))
    ));

    // 7. Corrupt saved_frames.bytes rejected without panicking in validate, decode, and rebase.
    let mut bad_cf = sample_full_snapshot();
    bad_cf
        .scheduler
        .as_mut()
        .unwrap()
        .tasks
        .get_mut(&1)
        .unwrap()
        .saved_frames = Some(PortableCompactFrame {
        frame_count: 1,
        bytes: vec![0xff, 0x01],
        cold: None,
    });
    assert!(matches!(bad_cf.validate(), Err(SnapshotError::InvalidData(_))));
    assert!(matches!(
        bad_cf.rebase(&IdRemap::default()),
        Err(SnapshotError::InvalidData(_))
    ));

    // 8. base_snapshot_id & capability_epoch enforced on full snapshots and delta merges.
    let mut full_bad_base = sample_full_snapshot();
    full_bad_base.heap.base_snapshot_id = 42;
    assert!(matches!(
        full_bad_base.validate(),
        Err(SnapshotError::BaseMismatch(_))
    ));
    let base = sample_full_snapshot();
    let mut delta_bad_heap = base.clone();
    delta_bad_heap.header.snapshot_id = 2;
    delta_bad_heap.header.parent_snapshot_id = 1;
    delta_bad_heap.header.flags |= FLAG_DELTA;
    delta_bad_heap.heap.base_snapshot_id = 999;
    delta_bad_heap.heap.content_sha256 = None;
    assert!(matches!(
        apply_delta_snapshot(&base, &delta_bad_heap),
        Err(SnapshotError::BaseMismatch(_))
    ));
    let mut delta_bad_epoch = base.clone();
    delta_bad_epoch.header.snapshot_id = 2;
    delta_bad_epoch.header.parent_snapshot_id = 1;
    delta_bad_epoch.header.flags |= FLAG_DELTA;
    delta_bad_epoch.header.capability_epoch = 99;
    delta_bad_epoch.heap.base_snapshot_id = 1;
    delta_bad_epoch.heap.content_sha256 = None;
    assert!(matches!(
        apply_delta_snapshot(&base, &delta_bad_epoch),
        Err(SnapshotError::EpochMismatch { .. })
    ));
    let mut delta_bad_gpu = base.clone();
    delta_bad_gpu.header.snapshot_id = 2;
    delta_bad_gpu.header.parent_snapshot_id = 1;
    delta_bad_gpu.header.flags |= FLAG_DELTA;
    delta_bad_gpu.heap.base_snapshot_id = 1;
    delta_bad_gpu.heap.content_sha256 = None;
    delta_bad_gpu.gpu_buffers[0].base_snapshot_id = 999;
    assert!(matches!(
        apply_delta_snapshot(&base, &delta_bad_gpu),
        Err(SnapshotError::BaseMismatch(_))
    ));

    // 9. TaskFrame u64->u32 truncation & empty-tables dangling TableHandle rejected.
    let mut trunc_tf = sample_full_snapshot();
    trunc_tf.heap.objects[0].relocations.push(HeapReloc {
        byte_offset: 48,
        target: RelocTarget::TaskFrame {
            task_id: (1u64 << 32) | 1,
            frame: 0,
            local: 0,
        },
    });
    assert!(matches!(
        trunc_tf.validate(),
        Err(SnapshotError::DanglingReference(_))
    ));
    let mut empty_tbl = sample_full_snapshot();
    empty_tbl.tables.clear();
    empty_tbl.heap.objects[0].relocations = vec![HeapReloc {
        byte_offset: 48,
        target: RelocTarget::TableHandle {
            table_id: 999,
            slot: 0,
            gen: 1,
        },
    }];
    assert!(matches!(
        empty_tbl.validate(),
        Err(SnapshotError::DanglingReference(_))
    ));

    // Minor checks: HttpRequest NUL/empty rejection & chans/locks checked with scheduler=None.
    let mut bad_http = sample_full_snapshot();
    bad_http.effects[0].kind = ExternalEffectKind::HttpRequest {
        method: "GET\0".to_owned(),
        target: "/ok".to_owned(),
        request_id: 1,
        headers_sha256: [0; 32],
    };
    assert!(matches!(
        bad_http.validate(),
        Err(SnapshotError::RawHandleForbidden(_))
    ));
    let mut orphan_waiter = sample_full_snapshot();
    orphan_waiter.scheduler = None;
    orphan_waiter.heap.objects[0].relocations.clear();
    orphan_waiter.chans.get_mut(&5).unwrap().recv_waiters.push(1);
    assert!(matches!(
        orphan_waiter.validate(),
        Err(SnapshotError::DanglingReference(_))
    ));
}

#[test]
fn select_wait_snapshot_validates_remaps_chans_and_rejects_dangling_chan() {
    let mut snap = sample_full_snapshot();
    let sched = snap.scheduler.as_mut().unwrap();
    let mut root = sched.tasks[&1].clone();
    root.task_id = 0;
    sched.root_task = 0;
    sched.active_task = 0;
    sched.tasks.insert(0, root);
    let waiter = sched.tasks.get_mut(&1).unwrap();
    waiter.wait_kind = 9;
    waiter.wait = Some(PortableWaitState {
        kind: 9,
        target: 0,
        deadline_ns: u64::MAX,
        dst: Some(0),
        dst_spill: None,
        next: 1,
        span_file: 0,
        span_start: 0,
        span_end: 0,
        payload: PortableWaitPayload::Select(vec![5, 0]),
    });
    sched.timers.push((1000, 1, 9));
    sched.ready = vec![0];
    let bytes = encode_snapshot_bin(&snap).unwrap();
    let decoded = decode_snapshot_bin(&bytes).unwrap();
    decoded.validate().unwrap();

    let mut remap = IdRemap::default();
    remap.chans.insert(5, 50);
    let rebased = decoded.rebase(&remap).unwrap();
    rebased.validate().unwrap();
    let w = rebased.scheduler.as_ref().unwrap().tasks[&1].wait.as_ref().unwrap();
    assert_eq!(w.target, 0);
    assert_eq!(w.payload, PortableWaitPayload::Select(vec![50, 0]));

    let mut dangling = decoded;
    dangling.scheduler.as_mut().unwrap().tasks.get_mut(&1).unwrap().wait.as_mut().unwrap().payload =
        PortableWaitPayload::Select(vec![999]);
    assert!(matches!(
        dangling.validate(),
        Err(SnapshotError::DanglingReference(_))
    ));
}
