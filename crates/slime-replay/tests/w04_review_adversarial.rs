//! Independent blind adversarial tests for W04 (`SLMSNP01` snapshots, rebasing,
//! capability rebinding, secret scrubbing, delta merges, and concurrency barrier).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;

use slime_replay::identity::ResourceFamily;
use slime_replay::slimerun::LogicalHandle;
use slime_replay::snapshot::{
    apply_delta_snapshot, decode_snapshot_bin, encode_snapshot_bin, rebind_effects,
    scrub_snapshot_secrets, CapabilityRebinder, CowPageHeap, EffectState, ExternalEffectKind,
    ExternalEffectRequest, FileOpenMode, GpuBufferFormat, GpuBufferSnapshot, HeapObject,
    HeapReloc, HeapSnapshot, IdRemap, PortableChan, PortableCompactFrame, PortableLock,
    PortableScheduler, PortableTable, PortableTask, PortableValue, ProgramSnapshot, RebindPolicy,
    RelocTarget, RuntimeCounters, SnapshotCoordinator, SnapshotError, SnapshotHeader, FLAG_DELTA,
    FLAG_PORTABLE, MAX_SNAPSHOT_BYTES, SNAPSHOT_PAGE_SIZE, SNAPSHOT_VERSION,
};

fn base_snapshot(snapshot_id: u64) -> ProgramSnapshot {
    ProgramSnapshot {
        header: SnapshotHeader::portable_default([0x11; 32], [0x22; 32], snapshot_id),
        counters: RuntimeCounters::default(),
        heap: HeapSnapshot::empty(),
        tables: Vec::new(),
        globals: Vec::new(),
        frames: Vec::new(),
        temp_cells: BTreeMap::new(),
        heap_cells: BTreeMap::new(),
        shared_cells: BTreeMap::new(),
        borrowed_fat_refs: BTreeMap::new(),
        fat_cell_vtables: BTreeMap::new(),
        atomics: BTreeMap::new(),
        chans: BTreeMap::new(),
        typed_handles: Default::default(),
        locks: BTreeMap::new(),
        task_scopes: BTreeMap::new(),
        scheduler: None,
        gpu_buffers: Vec::new(),
        effects: Vec::new(),
        stdout: String::new(),
    }
}

fn minimal_task(tid: u32) -> PortableTask {
    PortableTask {
        task_id: tid,
        parent: None,
        scope_id: None,
        base_depth: 0,
        top_depth: 0,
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
    }
}

fn file_effect(handle: LogicalHandle, key: &str, policy: RebindPolicy) -> ExternalEffectRequest {
    ExternalEffectRequest {
        logical_handle: handle,
        family: ResourceFamily::File,
        kind: ExternalEffectKind::File {
            path_key: format!("store/{key}.dat"),
            mode: FileOpenMode::ReadWrite,
            cursor: 16,
            content_sha256: None,
        },
        idempotency_key: key.to_owned(),
        state: EffectState::Open,
        rebind_policy: policy,
    }
}

struct MapRebinder {
    epoch: u64,
    map: BTreeMap<LogicalHandle, LogicalHandle>,
}

impl CapabilityRebinder for MapRebinder {
    fn expected_epoch(&self) -> u64 {
        self.epoch
    }
    fn rebind(&mut self, req: &ExternalEffectRequest) -> Result<LogicalHandle, SnapshotError> {
        self.map
            .get(&req.logical_handle)
            .copied()
            .ok_or_else(|| SnapshotError::RebindDenied("missing handle".to_owned()))
    }
}

/// Defect 1a: swapping two external effect handles in `rebind_effects` must swap both
/// `rebound.effects` and `heap.objects[].relocations` once (not double-swap `effects` back).
#[test]
fn adv_rebind_effects_swap_does_not_cross_wire_handles() {
    let h1 = LogicalHandle::new(1, 1).unwrap();
    let h2 = LogicalHandle::new(1, 2).unwrap();
    let mut snap = base_snapshot(1);
    snap.heap = HeapSnapshot {
        page_size: SNAPSHOT_PAGE_SIZE as u32,
        total_bytes: SNAPSHOT_PAGE_SIZE as u64,
        base_snapshot_id: 0,
        dirty_pages: Vec::new(),
        objects: vec![
            HeapObject {
                alloc_id: 1,
                offset: 0,
                len: 16,
                type_hash: 1,
                relocations: vec![HeapReloc {
                    byte_offset: 0,
                    target: RelocTarget::ExternalEffect(h1),
                }],
            },
            HeapObject {
                alloc_id: 2,
                offset: 16,
                len: 16,
                type_hash: 1,
                relocations: vec![HeapReloc {
                    byte_offset: 0,
                    target: RelocTarget::ExternalEffect(h2),
                }],
            },
        ],
        content_sha256: None,
    };
    snap.effects = vec![
        file_effect(h1, "k1", RebindPolicy::ReopenWithCapability),
        file_effect(h2, "k2", RebindPolicy::ReopenWithCapability),
    ];
    let mut map = BTreeMap::new();
    map.insert(h1, h2);
    map.insert(h2, h1);
    let mut rebinder = MapRebinder { epoch: 0, map };
    let (rebound, _) = rebind_effects(&snap, &mut rebinder).expect("swap rebind should succeed");

    let k1_handle = rebound
        .effects
        .iter()
        .find(|e| e.idempotency_key == "k1")
        .unwrap()
        .logical_handle;
    let k2_handle = rebound
        .effects
        .iter()
        .find(|e| e.idempotency_key == "k2")
        .unwrap()
        .logical_handle;
    assert_eq!(k1_handle, h2, "k1 effect must move to h2");
    assert_eq!(k2_handle, h1, "k2 effect must move to h1");
    assert_eq!(
        rebound.heap.objects[0].relocations[0].target,
        RelocTarget::ExternalEffect(h2)
    );
    assert_eq!(
        rebound.heap.objects[1].relocations[0].target,
        RelocTarget::ExternalEffect(h1)
    );
}

/// Defect 1b: shifting two handles upward (`h1 -> h2, h2 -> h3`) must succeed cleanly.
#[test]
fn adv_rebind_effects_shift_upward_succeeds() {
    let h1 = LogicalHandle::new(1, 1).unwrap();
    let h2 = LogicalHandle::new(1, 2).unwrap();
    let h3 = LogicalHandle::new(1, 3).unwrap();
    let mut snap = base_snapshot(1);
    snap.effects = vec![
        file_effect(h1, "k1", RebindPolicy::ReopenWithCapability),
        file_effect(h2, "k2", RebindPolicy::ReopenWithCapability),
    ];
    let mut map = BTreeMap::new();
    map.insert(h1, h2);
    map.insert(h2, h3);
    let mut rebinder = MapRebinder { epoch: 0, map };
    let (rebound, _) = rebind_effects(&snap, &mut rebinder).expect("shift rebind should succeed");
    assert_eq!(rebound.effects[0].logical_handle, h2);
    assert_eq!(rebound.effects[1].logical_handle, h3);
}

/// Defect 2: `rebase` must reject a remap that maps an ID onto an existing unmapped ID
/// instead of silently overwriting and dropping live state in BTreeMaps.
#[test]
fn adv_rebase_rejects_collision_with_surviving_unmapped_id() {
    let mut snap = base_snapshot(1);
    snap.heap_cells.insert(1, PortableValue::I32(111));
    snap.heap_cells.insert(2, PortableValue::I32(222));
    let mut heap_allocs = BTreeMap::new();
    heap_allocs.insert(1, 2);
    let res = snap.rebase(&IdRemap {
        heap_allocs,
        ..Default::default()
    });
    assert!(
        res.is_err(),
        "rebase silently clobbered heap_cell 2"
    );

    let mut snap_t = base_snapshot(1);
    snap_t.temp_cells.insert(1, PortableValue::I32(1));
    snap_t.temp_cells.insert(2, PortableValue::I32(2));
    let mut temps = BTreeMap::new();
    temps.insert(1, 2);
    assert!(snap_t
        .rebase(&IdRemap {
            temps,
            ..Default::default()
        })
        .is_err());

    let mut snap_c = base_snapshot(1);
    snap_c.chans.insert(
        1,
        PortableChan {
            cap: 1,
            closed: false,
            buf: vec![PortableValue::I32(10)],
            recv_waiters: Vec::new(),
            send_waiters: Vec::new(),
        },
    );
    snap_c.chans.insert(
        2,
        PortableChan {
            cap: 1,
            closed: false,
            buf: vec![PortableValue::I32(20)],
            recv_waiters: Vec::new(),
            send_waiters: Vec::new(),
        },
    );
    let mut chans = BTreeMap::new();
    chans.insert(1, 2);
    assert!(snap_c
        .rebase(&IdRemap {
            chans,
            ..Default::default()
        })
        .is_err());

    let mut snap_l = base_snapshot(1);
    snap_l.locks.insert(
        1,
        PortableLock {
            locked: false,
            owner: None,
            value: PortableValue::I32(1),
            waiters: Vec::new(),
        },
    );
    snap_l.locks.insert(
        2,
        PortableLock {
            locked: true,
            owner: None,
            value: PortableValue::I32(2),
            waiters: Vec::new(),
        },
    );
    let mut locks = BTreeMap::new();
    locks.insert(1, 2);
    assert!(snap_l
        .rebase(&IdRemap {
            locks,
            ..Default::default()
        })
        .is_err());

    let mut snap_s = base_snapshot(1);
    let mut tasks = BTreeMap::new();
    tasks.insert(1, minimal_task(1));
    tasks.insert(2, minimal_task(2));
    snap_s.scheduler = Some(PortableScheduler {
        root_task: 1,
        active_task: 1,
        tasks,
        scopes: BTreeMap::new(),
        ready: Vec::new(),
        priority_ready: Vec::new(),
        timers: Vec::new(),
        net_waiters: Vec::new(),
        chan_net_waiters: BTreeMap::new(),
        net_progress_gen: 1,
        quantum_yielded: Vec::new(),
        virtual_now_ns: 0,
        yield_quantum: 256,
        next_inline_scope: u64::MAX,
        resume_active: false,
        quantum_end: 0,
    });
    let mut task_map = BTreeMap::new();
    task_map.insert(1, 2);
    assert!(snap_s
        .rebase(&IdRemap {
            tasks: task_map,
            ..Default::default()
        })
        .is_err());
}

/// Defect 3: `rebase` must remap `fat_cell_vtables` keys alongside `heap_cells`.
#[test]
fn adv_rebase_remaps_fat_cell_vtables_keys() {
    let mut snap = base_snapshot(1);
    snap.heap_cells.insert(1, PortableValue::I32(42));
    snap.fat_cell_vtables.insert(1, 7);
    let mut heap_allocs = BTreeMap::new();
    heap_allocs.insert(1, 99);
    let rebased = snap
        .rebase(&IdRemap {
            heap_allocs,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(rebased.fat_cell_vtables.get(&99), Some(&7));
    assert_eq!(rebased.fat_cell_vtables.get(&1), None);
}

/// Defect 4: `rebase` must keep `TableInstance::arena_id` consistent with `Handle::table_id`
/// when `arena_id != table_id`.
#[test]
fn adv_rebase_preserves_arena_id_handle_relationship() {
    let mut snap = base_snapshot(1);
    snap.tables.push(PortableTable {
        table_id: 1,
        arena_id: 7,
        struct_id: None,
        col_names: Vec::new(),
        columns: Vec::new(),
        slots: Vec::new(),
        dense_to_slot: Vec::new(),
        free_list: Vec::new(),
        capacity: 4,
        alloc_events: 0,
        frozen: None,
    });
    snap.globals.push(PortableValue::Handle {
        table_id: 7,
        slot: 0,
        gen: 1,
    });
    let mut tables = BTreeMap::new();
    tables.insert(1, 10);
    let rebased = snap
        .rebase(&IdRemap {
            tables,
            ..Default::default()
        })
        .unwrap();
    let PortableValue::Handle { table_id, .. } = rebased.globals[0] else {
        panic!("expected handle");
    };
    assert_eq!(
        table_id, rebased.tables[0].arena_id,
        "handle table_id ({table_id}) detached from table arena_id ({})",
        rebased.tables[0].arena_id
    );
}

/// Defect 5: `scrub_snapshot_secrets` leaves `heap.content_sha256` stale so
/// `CowPageHeap::from_full_snapshot` fails with `ChecksumMismatch`.
#[test]
fn adv_scrub_snapshot_secrets_keeps_heap_restorable() {
    let mut heap = CowPageHeap::zeroed(SNAPSHOT_PAGE_SIZE).unwrap();
    let secret = b"TOP_SECRET_TOKEN";
    heap.write(16, secret).unwrap();
    let mut snap = base_snapshot(1);
    snap.heap = heap.snapshot_full(Vec::new(), true);
    scrub_snapshot_secrets(&mut snap, &[(0, vec![(16, 16 + secret.len())])], &[]);
    assert!(snap.header.secrets_scrubbed());
    let restored = CowPageHeap::from_full_snapshot(&snap.heap)
        .expect("scrubbed heap must still restore cleanly");
    assert_eq!(restored.read(16, secret.len()).unwrap(), vec![0u8; secret.len()]);
}

/// Defect 6: small crafted `SLMSNP01` archive with large zero-page `total_bytes` (512 MiB >
/// 256 MiB limit) must return `Err(LimitExceeded)` instead of allocating 512 MiB.
#[test]
fn adv_zero_page_bomb_bounded_in_gpu_materialize_and_apply_delta() {
    let bomb_bytes = (MAX_SNAPSHOT_BYTES * 2) as u64; // 512 MiB > 256 MiB cap
    let mut full = base_snapshot(1);
    full.gpu_buffers.push(GpuBufferSnapshot {
        buffer_id: 1,
        element_count: bomb_bytes,
        stride_bytes: 1,
        format: GpuBufferFormat::Bytes,
        usage_flags: 0,
        total_bytes: bomb_bytes,
        math_mode: None,
        page_size: SNAPSHOT_PAGE_SIZE as u32,
        base_snapshot_id: 0,
        dirty_pages: Vec::new(),
        content_sha256: None,
    });
    let encoded = encode_snapshot_bin(&full);
    assert!(
        matches!(encoded, Err(SnapshotError::LimitExceeded(_))),
        "expected LimitExceeded encoding 512 MiB GPU buffer, got {:?}",
        encoded.as_ref().map(|v| v.len())
    );
    let direct_gpu = full.gpu_buffers[0].materialize();
    assert!(
        matches!(direct_gpu, Err(SnapshotError::LimitExceeded(_))),
        "expected LimitExceeded on 512 MiB GPU materialize, got {:?}",
        direct_gpu.as_ref().map(|v| v.len())
    );

    let mut base = base_snapshot(1);
    base.heap.total_bytes = bomb_bytes;
    base.heap.content_sha256 = None;
    let mut delta = base_snapshot(2);
    delta.header.flags = FLAG_PORTABLE | FLAG_DELTA;
    delta.header.parent_snapshot_id = 1;
    delta.heap.total_bytes = bomb_bytes;
    delta.heap.base_snapshot_id = 1;
    delta.heap.content_sha256 = Some([0xaa; 32]);
    let delta_res = apply_delta_snapshot(&base, &delta);
    assert!(
        matches!(delta_res, Err(SnapshotError::LimitExceeded(_))),
        "expected LimitExceeded on 512 MiB delta digest check, got {:?}",
        delta_res.as_ref().map(|_| "Ok(snapshot)")
    );
}

/// Defect 7: corrupt `saved_frames.bytes` inside a valid-checksum `SLMSNP01` must return `Err`,
/// never panic during `rebase`.
#[test]
fn adv_corrupt_saved_frames_does_not_panic_on_rebase() {
    let mut snap = base_snapshot(1);
    let mut t = minimal_task(1);
    t.saved_frames = Some(PortableCompactFrame {
        frame_count: 1,
        bytes: vec![0xff, 0x01],
        cold: None,
    });
    let mut tasks = BTreeMap::new();
    tasks.insert(1, t);
    snap.scheduler = Some(PortableScheduler {
        root_task: 1,
        active_task: 1,
        tasks,
        scopes: BTreeMap::new(),
        ready: Vec::new(),
        priority_ready: Vec::new(),
        timers: Vec::new(),
        net_waiters: Vec::new(),
        chan_net_waiters: BTreeMap::new(),
        net_progress_gen: 1,
        quantum_yielded: Vec::new(),
        virtual_now_ns: 0,
        yield_quantum: 256,
        next_inline_scope: u64::MAX,
        resume_active: false,
        quantum_end: 0,
    });
    let wire = encode_snapshot_bin(&snap);
    assert!(
        wire.is_err(),
        "encode_snapshot_bin must reject corrupt saved_frames"
    );
    let res = catch_unwind(AssertUnwindSafe(|| snap.rebase(&IdRemap::default())));
    assert!(
        matches!(res, Ok(Err(_))),
        "corrupt saved_frames must return Err instead of panicking/succeeding: {res:?}"
    );
}

/// Defect 8: `heap.base_snapshot_id` and `gpu.base_snapshot_id` must match snapshot header/base.
#[test]
fn adv_delta_and_full_base_snapshot_id_mismatch_rejected() {
    let mut full = base_snapshot(1);
    full.heap.base_snapshot_id = 42;
    assert!(
        matches!(full.validate(), Err(SnapshotError::BaseMismatch(_))),
        "full snapshot with nonzero heap.base_snapshot_id must fail validate()"
    );

    let mut base = base_snapshot(1);
    base.gpu_buffers.push(GpuBufferSnapshot::from_bytes(
        1,
        16,
        1,
        GpuBufferFormat::Bytes,
        0,
        &[0u8; 16],
        None,
    ).unwrap());
    let mut delta = base_snapshot(2);
    delta.header.flags = FLAG_PORTABLE | FLAG_DELTA;
    delta.header.parent_snapshot_id = 1;
    delta.heap.base_snapshot_id = 999;
    assert!(
        matches!(apply_delta_snapshot(&base, &delta), Err(SnapshotError::BaseMismatch(_))),
        "delta with mismatched heap.base_snapshot_id must fail"
    );

    let mut delta2 = base_snapshot(2);
    delta2.header.flags = FLAG_PORTABLE | FLAG_DELTA;
    delta2.header.parent_snapshot_id = 1;
    delta2.heap.base_snapshot_id = 1;
    delta2.gpu_buffers.push(GpuBufferSnapshot {
        buffer_id: 1,
        element_count: 16,
        stride_bytes: 1,
        format: GpuBufferFormat::Bytes,
        usage_flags: 0,
        total_bytes: 16,
        math_mode: None,
        page_size: SNAPSHOT_PAGE_SIZE as u32,
        base_snapshot_id: 999,
        dirty_pages: Vec::new(),
        content_sha256: None,
    });
    assert!(
        matches!(apply_delta_snapshot(&base, &delta2), Err(SnapshotError::BaseMismatch(_))),
        "delta GPU buffer with mismatched base_snapshot_id must fail"
    );
}

/// Defect 9: `RelocTarget::TaskFrame` must not truncate `u64` to `u32`, and dangling
/// `RelocTarget::TableHandle` must fail even when `tables` is empty.
#[test]
fn adv_reloc_task_truncation_and_empty_tables_handle_rejected() {
    let mut snap = base_snapshot(1);
    let mut tasks = BTreeMap::new();
    tasks.insert(1, minimal_task(1));
    snap.scheduler = Some(PortableScheduler {
        root_task: 1,
        active_task: 1,
        tasks,
        scopes: BTreeMap::new(),
        ready: Vec::new(),
        priority_ready: Vec::new(),
        timers: Vec::new(),
        net_waiters: Vec::new(),
        chan_net_waiters: BTreeMap::new(),
        net_progress_gen: 1,
        quantum_yielded: Vec::new(),
        virtual_now_ns: 0,
        yield_quantum: 256,
        next_inline_scope: u64::MAX,
        resume_active: false,
        quantum_end: 0,
    });
    snap.heap = HeapSnapshot {
        page_size: SNAPSHOT_PAGE_SIZE as u32,
        total_bytes: SNAPSHOT_PAGE_SIZE as u64,
        base_snapshot_id: 0,
        dirty_pages: Vec::new(),
        objects: vec![HeapObject {
            alloc_id: 1,
            offset: 0,
            len: 16,
            type_hash: 1,
            relocations: vec![HeapReloc {
                byte_offset: 0,
                target: RelocTarget::TaskFrame {
                    task_id: (1u64 << 32) | 1,
                    frame: 0,
                    local: 0,
                },
            }],
        }],
        content_sha256: None,
    };
    assert!(
        matches!(snap.validate(), Err(SnapshotError::DanglingReference(_))),
        "truncated u64 task_id must be rejected"
    );

    let mut snap2 = base_snapshot(1);
    snap2.heap = HeapSnapshot {
        page_size: SNAPSHOT_PAGE_SIZE as u32,
        total_bytes: SNAPSHOT_PAGE_SIZE as u64,
        base_snapshot_id: 0,
        dirty_pages: Vec::new(),
        objects: vec![HeapObject {
            alloc_id: 1,
            offset: 0,
            len: 16,
            type_hash: 1,
            relocations: vec![HeapReloc {
                byte_offset: 0,
                target: RelocTarget::TableHandle {
                    table_id: 999,
                    slot: 0,
                    gen: 1,
                },
            }],
        }],
        content_sha256: None,
    };
    assert!(
        matches!(snap2.validate(), Err(SnapshotError::DanglingReference(_))),
        "dangling TableHandle must be rejected even when tables is empty"
    );
}

/// Independent codec robustness: every prefix truncation, single-bit flip, trailing byte,
/// bad magic, wrong version, and unknown flag must be rejected cleanly with zero panics.
#[test]
fn adv_codec_rejects_truncation_bitflips_version_and_trailing_bytes() {
    let mut snap = base_snapshot(7);
    snap.stdout = "hello-w04".to_owned();
    snap.globals.push(PortableValue::F64Bits(0x7ff8_0000_0000_1234)); // NaN payload
    let valid = encode_snapshot_bin(&snap).unwrap();

    // Every single prefix length must fail cleanly.
    for len in 0..valid.len() {
        assert!(decode_snapshot_bin(&valid[..len]).is_err(), "prefix {len} accepted");
    }
    // Single-bit flips across the whole archive.
    for i in 0..valid.len() {
        let mut flipped = valid.clone();
        flipped[i] ^= 0x01;
        assert!(decode_snapshot_bin(&flipped).is_err(), "bitflip at {i} accepted");
    }
    // Trailing byte.
    let mut extra = valid.clone();
    extra.push(0);
    assert!(matches!(
        decode_snapshot_bin(&extra),
        Err(SnapshotError::ChecksumMismatch)
    ));
    // Re-signed bad version & unknown flags via raw SHA helper.
    let mut bad_ver = base_snapshot(1);
    bad_ver.header.version = SNAPSHOT_VERSION + 1;
    assert!(matches!(
        encode_snapshot_bin(&bad_ver),
        Err(SnapshotError::UnsupportedVersion(_))
    ));
    let mut bad_flags = base_snapshot(1);
    bad_flags.header.flags = FLAG_PORTABLE | 0x8000;
    assert!(matches!(
        encode_snapshot_bin(&bad_flags),
        Err(SnapshotError::UnknownFlags(_))
    ));
    // Exact NaN payload preserved.
    let rt = decode_snapshot_bin(&valid).unwrap();
    assert_eq!(rt.globals[0], PortableValue::F64Bits(0x7ff8_0000_0000_1234));
}

/// Concurrent `SnapshotCoordinator` barrier invariant under panicking mutator unwinds.
#[test]
fn adv_coordinator_survives_mutator_panic_and_serializes_epochs() {
    let coord = Arc::new(SnapshotCoordinator::new());
    let active = Arc::new(AtomicUsize::new(0));
    let paused = Arc::new(AtomicBool::new(false));
    let violations = Arc::new(AtomicUsize::new(0));

    let mut handles = Vec::new();
    for id in 0..6 {
        let c = Arc::clone(&coord);
        let a = Arc::clone(&active);
        let p = Arc::clone(&paused);
        let v = Arc::clone(&violations);
        handles.push(thread::spawn(move || {
            for iter in 0..200 {
                let res = catch_unwind(AssertUnwindSafe(|| {
                    let _g = c.enter_mutator().unwrap();
                    if p.load(Ordering::SeqCst) {
                        v.fetch_add(1, Ordering::SeqCst);
                    }
                    a.fetch_add(1, Ordering::SeqCst);
                    if id == 0 && iter == 50 {
                        a.fetch_sub(1, Ordering::SeqCst);
                        panic!("simulated mutator panic");
                    }
                    thread::yield_now();
                    a.fetch_sub(1, Ordering::SeqCst);
                }));
                if id == 0 && iter == 50 {
                    assert!(res.is_err());
                } else {
                    assert!(res.is_ok());
                }
            }
        }));
    }

    let mut epochs = BTreeSet::new();
    for _ in 0..80 {
        let pg = coord.pause_for_snapshot().unwrap();
        paused.store(true, Ordering::SeqCst);
        if active.load(Ordering::SeqCst) != 0 {
            violations.fetch_add(1, Ordering::SeqCst);
        }
        epochs.insert(pg.epoch());
        thread::yield_now();
        paused.store(false, Ordering::SeqCst);
    }
    for h in handles {
        h.join().unwrap();
    }
    assert_eq!(violations.load(Ordering::SeqCst), 0);
    assert_eq!(epochs.len(), 80);
}

/// Round 2 edge cases: delta epoch mismatch, HttpRequest NUL/empty, dangling waiters without
/// scheduler, zero GPU remap target, and nested table `next_arena_id` bump.
#[test]
fn adv_round2_epoch_http_waiters_zero_remap_and_nested_arena() {
    let mut base = base_snapshot(1);
    base.header.capability_epoch = 1;
    let mut delta = base_snapshot(2);
    delta.header.flags = FLAG_PORTABLE | FLAG_DELTA;
    delta.header.parent_snapshot_id = 1;
    delta.header.capability_epoch = 2;
    delta.heap.base_snapshot_id = 1;
    assert!(matches!(
        apply_delta_snapshot(&base, &delta),
        Err(SnapshotError::EpochMismatch { expected: 1, found: 2 })
    ));

    let h1 = LogicalHandle::new(1, 1).unwrap();
    let mut http_bad = base_snapshot(1);
    http_bad.effects.push(ExternalEffectRequest {
        logical_handle: h1,
        family: ResourceFamily::NetConn,
        kind: ExternalEffectKind::HttpRequest {
            method: "GET\0".to_owned(),
            target: "/ok".to_owned(),
            request_id: 1,
            headers_sha256: [0; 32],
        },
        idempotency_key: "http-1".to_owned(),
        state: EffectState::Open,
        rebind_policy: RebindPolicy::ReopenWithCapability,
    });
    assert!(matches!(
        http_bad.validate(),
        Err(SnapshotError::RawHandleForbidden(_))
    ));

    let mut no_sched = base_snapshot(1);
    no_sched.chans.insert(
        1,
        PortableChan {
            cap: 1,
            closed: false,
            buf: Vec::new(),
            recv_waiters: vec![7],
            send_waiters: Vec::new(),
        },
    );
    assert!(matches!(
        no_sched.validate(),
        Err(SnapshotError::DanglingReference(_))
    ));

    let mut zero_gpu = base_snapshot(1);
    zero_gpu.gpu_buffers.push(
        GpuBufferSnapshot::from_bytes(1, 4, 1, GpuBufferFormat::Bytes, 0, &[1, 2, 3, 4], None)
            .unwrap(),
    );
    let mut gpu_buffers = BTreeMap::new();
    gpu_buffers.insert(1, 0);
    assert!(zero_gpu
        .rebase(&IdRemap {
            gpu_buffers,
            ..Default::default()
        })
        .is_err());

    let mut nested = base_snapshot(1);
    nested.globals.push(PortableValue::Table(PortableTable {
        table_id: 2,
        arena_id: 41,
        struct_id: None,
        col_names: Vec::new(),
        columns: Vec::new(),
        slots: Vec::new(),
        dense_to_slot: Vec::new(),
        free_list: Vec::new(),
        capacity: 1,
        alloc_events: 0,
        frozen: None,
    }));
    let rebased = nested.rebase(&IdRemap::default()).unwrap();
    assert!(rebased.counters.next_arena_id >= 42);
}
