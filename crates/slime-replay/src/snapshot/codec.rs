//! Canonical little-endian `SLMSNP01` binary codec with FIPS 180-4 SHA-256 integrity,
//! strict pre-allocation bounds, recursion depth caps, delta merging, and JSON export.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::identity::{sha256, ResourceFamily};
use crate::slimerun::{GpuMathModeRecord, LogicalHandle, ReplayFidelity};
use crate::snapshot::heap::{
    merge_dirty_pages, DirtyPage, GpuBufferFormat, GpuBufferSnapshot, HeapObject, HeapReloc,
    HeapSnapshot, RelocTarget,
};
use crate::snapshot::state::{
    AtomicSnapshot, EffectState, ExternalEffectKind, ExternalEffectRequest, FileOpenMode,
    PortableChan, PortableColumn, PortableColumns, PortableCompactCold, PortableCompactFrame,
    PortableCompactRef, PortableFrame, PortableLock, PortableLockGuard, PortableNetWaitArgs,
    PortablePendingStart, PortablePlace, PortableProjection, PortableRefStep, PortableRefTarget,
    PortableSchedScope, PortableScheduler, PortableSlotArgs, PortableSlotEntry, PortableSocketArgs,
    PortableTable, PortableTask, PortableTaskScope, PortableValue, PortableWaitOutcome,
    PortableWaitPayload, PortableWaitState, ProgramSnapshot, RebindPolicy, RuntimeCounters,
};
use crate::snapshot::{
    SnapshotError, SnapshotHeader, TargetArch, FLAG_DELTA, KNOWN_FLAGS_MASK, MAX_SNAPSHOT_BYTES,
    MAX_SNAPSHOT_ITEMS, MAX_SNAPSHOT_PAGES, MAX_SNAPSHOT_STRING_LEN, MAX_VALUE_DEPTH,
    SNAPSHOT_MAGIC, SNAPSHOT_PAGE_SIZE, SNAPSHOT_VERSION,
};

/// Encodes a validated [`ProgramSnapshot`] into canonical checksummed `SLMSNP01` bytes.
pub fn encode_snapshot_bin(snap: &ProgramSnapshot) -> Result<Vec<u8>, SnapshotError> {
    snap.validate()?;
    let mut body = Vec::new();
    let h = &snap.header;
    body.extend_from_slice(&h.version.to_le_bytes());
    body.extend_from_slice(&h.flags.to_le_bytes());
    body.extend_from_slice(&h.program_sha256);
    body.extend_from_slice(&h.schema_sha256);
    w_str(&h.source_target, &mut body)?;
    body.push(h.source_arch as u8);
    body.extend_from_slice(&h.snapshot_id.to_le_bytes());
    body.extend_from_slice(&h.parent_snapshot_id.to_le_bytes());
    body.extend_from_slice(&h.tick.to_le_bytes());
    body.extend_from_slice(&h.virtual_now_ns.to_le_bytes());
    body.extend_from_slice(&h.step_count.to_le_bytes());
    body.extend_from_slice(&h.seed.to_le_bytes());
    body.push(h.fidelity as u8);
    body.extend_from_slice(&h.capability_epoch.to_le_bytes());

    let c = &snap.counters;
    for &u in &[
        c.tick,
        c.steps,
        c.virtual_now_ns,
        c.alloc_count,
        c.free_count,
        c.drop_count,
        c.max_memory_bytes,
        c.reserved_bytes,
        c.next_heap_id,
        c.next_temp_id,
        c.next_shared_id,
        c.next_fat_ref_id,
        c.next_sync_id,
    ] {
        body.extend_from_slice(&u.to_le_bytes());
    }
    body.extend_from_slice(&c.next_arena_id.to_le_bytes());
    body.extend_from_slice(&c.task_id.to_le_bytes());
    body.extend_from_slice(&c.last_task_id.to_le_bytes());

    // Heap
    body.extend_from_slice(&snap.heap.page_size.to_le_bytes());
    body.extend_from_slice(&snap.heap.total_bytes.to_le_bytes());
    body.extend_from_slice(&snap.heap.base_snapshot_id.to_le_bytes());
    w_opt_sha(&snap.heap.content_sha256, &mut body);
    w_dirty_pages(&snap.heap.dirty_pages, &mut body)?;
    w_len(snap.heap.objects.len(), MAX_SNAPSHOT_ITEMS, "heap.objects", &mut body)?;
    for obj in &snap.heap.objects {
        body.extend_from_slice(&obj.alloc_id.to_le_bytes());
        body.extend_from_slice(&obj.offset.to_le_bytes());
        body.extend_from_slice(&obj.len.to_le_bytes());
        body.extend_from_slice(&obj.type_hash.to_le_bytes());
        w_len(obj.relocations.len(), MAX_SNAPSHOT_ITEMS, "heap.relocs", &mut body)?;
        for rel in &obj.relocations {
            body.extend_from_slice(&rel.byte_offset.to_le_bytes());
            match &rel.target {
                RelocTarget::HeapAlloc(a) => {
                    body.push(0);
                    body.extend_from_slice(&a.to_le_bytes());
                }
                RelocTarget::TaskFrame {
                    task_id,
                    frame,
                    local,
                } => {
                    body.push(1);
                    body.extend_from_slice(&task_id.to_le_bytes());
                    body.extend_from_slice(&frame.to_le_bytes());
                    body.extend_from_slice(&local.to_le_bytes());
                }
                RelocTarget::TableHandle {
                    table_id,
                    slot,
                    gen,
                } => {
                    body.push(2);
                    body.extend_from_slice(&table_id.to_le_bytes());
                    body.extend_from_slice(&slot.to_le_bytes());
                    body.extend_from_slice(&gen.to_le_bytes());
                }
                RelocTarget::GpuBuffer(b) => {
                    body.push(3);
                    body.extend_from_slice(&b.to_le_bytes());
                }
                RelocTarget::ExternalEffect(lh) => {
                    body.push(4);
                    body.extend_from_slice(&lh.pack().to_le_bytes());
                }
            }
        }
    }

    // Tables
    w_len(snap.tables.len(), MAX_SNAPSHOT_ITEMS, "tables", &mut body)?;
    for t in &snap.tables {
        w_table(t, &mut body, 0)?;
    }

    // Globals & active frames
    w_len(snap.globals.len(), MAX_SNAPSHOT_ITEMS, "globals", &mut body)?;
    for v in &snap.globals {
        w_val(v, &mut body, 0)?;
    }
    w_len(snap.frames.len(), MAX_SNAPSHOT_ITEMS, "frames", &mut body)?;
    for fr in &snap.frames {
        w_frame(fr, &mut body)?;
    }

    // Cell maps
    w_val_map(&snap.temp_cells, &mut body)?;
    w_val_map(&snap.heap_cells, &mut body)?;
    w_len(snap.shared_cells.len(), MAX_SNAPSHOT_ITEMS, "shared_cells", &mut body)?;
    for (&k, (a, b, v)) in &snap.shared_cells {
        body.extend_from_slice(&k.to_le_bytes());
        body.extend_from_slice(&a.to_le_bytes());
        body.extend_from_slice(&b.to_le_bytes());
        match v {
            Some(val) => {
                body.push(1);
                w_val(val, &mut body, 0)?;
            }
            None => body.push(0),
        }
    }
    w_len(snap.borrowed_fat_refs.len(), MAX_SNAPSHOT_ITEMS, "borrowed_fat_refs", &mut body)?;
    for (&k, rt) in &snap.borrowed_fat_refs {
        body.extend_from_slice(&k.to_le_bytes());
        w_ref(rt, &mut body, 0)?;
    }
    w_len(snap.fat_cell_vtables.len(), MAX_SNAPSHOT_ITEMS, "fat_cell_vtables", &mut body)?;
    for (&k, &v) in &snap.fat_cell_vtables {
        body.extend_from_slice(&k.to_le_bytes());
        body.extend_from_slice(&v.to_le_bytes());
    }
    w_len(snap.atomics.len(), MAX_SNAPSHOT_ITEMS, "atomics", &mut body)?;
    for (&k, a) in &snap.atomics {
        body.extend_from_slice(&k.to_le_bytes());
        match *a {
            AtomicSnapshot::U64(n) => {
                body.push(0);
                body.extend_from_slice(&n.to_le_bytes());
            }
            AtomicSnapshot::Bool(b) => {
                body.push(1);
                body.push(u8::from(b));
            }
        }
    }
    w_len(snap.chans.len(), MAX_SNAPSHOT_ITEMS, "chans", &mut body)?;
    for (&k, ch) in &snap.chans {
        body.extend_from_slice(&k.to_le_bytes());
        body.extend_from_slice(&ch.cap.to_le_bytes());
        body.push(u8::from(ch.closed));
        w_len(ch.buf.len(), MAX_SNAPSHOT_ITEMS, "chan.buf", &mut body)?;
        for v in &ch.buf {
            w_val(v, &mut body, 0)?;
        }
        w_u32_vec(&ch.recv_waiters, &mut body)?;
        w_len(ch.send_waiters.len(), MAX_SNAPSHOT_ITEMS, "chan.send_waiters", &mut body)?;
        for (tid, v) in &ch.send_waiters {
            body.extend_from_slice(&tid.to_le_bytes());
            w_val(v, &mut body, 0)?;
        }
    }
    w_len(snap.locks.len(), MAX_SNAPSHOT_ITEMS, "locks", &mut body)?;
    for (&k, l) in &snap.locks {
        body.extend_from_slice(&k.to_le_bytes());
        body.push(u8::from(l.locked));
        w_opt_u32(l.owner, &mut body);
        w_val(&l.value, &mut body, 0)?;
        w_u32_vec(&l.waiters, &mut body)?;
    }
    w_len(snap.task_scopes.len(), MAX_SNAPSHOT_ITEMS, "task_scopes", &mut body)?;
    for (&k, sc) in &snap.task_scopes {
        body.extend_from_slice(&k.to_le_bytes());
        w_opt_u64(sc.limit, &mut body);
        w_opt_u64(sc.running_limit, &mut body);
        body.extend_from_slice(&sc.failed.to_le_bytes());
    }
    match &snap.scheduler {
        Some(s) => {
            body.push(1);
            w_sched(s, &mut body)?;
        }
        None => body.push(0),
    }

    // GPU buffers
    w_len(snap.gpu_buffers.len(), MAX_SNAPSHOT_ITEMS, "gpu_buffers", &mut body)?;
    for g in &snap.gpu_buffers {
        body.extend_from_slice(&g.buffer_id.to_le_bytes());
        body.extend_from_slice(&g.element_count.to_le_bytes());
        body.extend_from_slice(&g.stride_bytes.to_le_bytes());
        body.push(g.format as u8);
        body.extend_from_slice(&g.usage_flags.to_le_bytes());
        body.extend_from_slice(&g.total_bytes.to_le_bytes());
        match &g.math_mode {
            Some(m) => {
                body.push(1);
                w_str(&m.kernel_name, &mut body)?;
                w_str(&m.backend, &mut body)?;
                w_str(&m.mode, &mut body)?;
                body.extend_from_slice(&m.max_ulps.to_le_bytes());
                w_str(&m.device_fingerprint, &mut body)?;
                w_str(&m.shader_sha256, &mut body)?;
                match &m.proof_sha256 {
                    Some(p) => {
                        body.push(1);
                        w_str(p, &mut body)?;
                    }
                    None => body.push(0),
                }
            }
            None => body.push(0),
        }
        body.extend_from_slice(&g.page_size.to_le_bytes());
        body.extend_from_slice(&g.base_snapshot_id.to_le_bytes());
        w_opt_sha(&g.content_sha256, &mut body);
        w_dirty_pages(&g.dirty_pages, &mut body)?;
    }

    // External effect requests
    w_len(snap.effects.len(), MAX_SNAPSHOT_ITEMS, "effects", &mut body)?;
    for e in &snap.effects {
        body.extend_from_slice(&e.logical_handle.pack().to_le_bytes());
        w_str(e.family.as_str(), &mut body)?;
        w_effect_kind(&e.kind, &mut body)?;
        w_str(&e.idempotency_key, &mut body)?;
        match e.state {
            EffectState::Open => body.push(0),
            EffectState::PendingRead => body.push(1),
            EffectState::PendingWrite => body.push(2),
            EffectState::Committed { receipt_sha256 } => {
                body.push(3);
                body.extend_from_slice(&receipt_sha256);
            }
            EffectState::Closed => body.push(4),
        }
        body.push(e.rebind_policy as u8);
    }

    w_str(&snap.stdout, &mut body)?;
    // Preserve byte-for-byte encoding of snapshots without a byte counter.
    // The optional field is covered by the same digest as the rest of the body.
    if c.alloc_bytes != 0 {
        body.extend_from_slice(b"HBY1");
        body.extend_from_slice(&c.alloc_bytes.to_le_bytes());
    }
    if c.buffer_copies != 0 {
        body.extend_from_slice(b"BCP1");
        body.extend_from_slice(&c.buffer_copies.to_le_bytes());
    }

    if snap.typed_handles.last_key != 0 {
        body.extend_from_slice(b"HND1");
        body.extend_from_slice(&snap.typed_handles.last_key.to_le_bytes());
        w_len(snap.typed_handles.slots.len(), MAX_SNAPSHOT_ITEMS, "typed handles", &mut body)?;
        for (&key, (tag, value)) in &snap.typed_handles.slots {
            body.extend_from_slice(&key.to_le_bytes());
            body.extend_from_slice(&tag.to_le_bytes());
            body.push(u8::from(value.is_some()));
            if let Some(value) = value {
                w_val(value, &mut body, 0)?;
            }
        }
    }
    let total = 8usize
        .checked_add(body.len())
        .and_then(|n| n.checked_add(32))
        .ok_or_else(|| SnapshotError::LimitExceeded("snapshot size overflow".to_owned()))?;
    if total > MAX_SNAPSHOT_BYTES {
        return Err(SnapshotError::LimitExceeded(format!(
            "encoded snapshot ({total} B) exceeds MAX_SNAPSHOT_BYTES ({MAX_SNAPSHOT_BYTES})"
        )));
    }
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(SNAPSHOT_MAGIC);
    out.extend_from_slice(&body);
    let digest = sha256(&out);
    out.extend_from_slice(&digest);
    Ok(out)
}

/// Decodes and fully validates a checksummed `SLMSNP01` binary snapshot.
pub fn decode_snapshot_bin(bytes: &[u8]) -> Result<ProgramSnapshot, SnapshotError> {
    if bytes.len() > MAX_SNAPSHOT_BYTES {
        return Err(SnapshotError::LimitExceeded(format!(
            "snapshot size {} exceeds MAX_SNAPSHOT_BYTES ({MAX_SNAPSHOT_BYTES})",
            bytes.len()
        )));
    }
    if bytes.len() < 40 {
        return Err(SnapshotError::Truncated("header or SHA-256 trailer"));
    }
    if &bytes[..8] != SNAPSHOT_MAGIC {
        return Err(SnapshotError::BadMagic);
    }
    let payload_end = bytes.len() - 32;
    let want_sha = &bytes[payload_end..];
    if &sha256(&bytes[..payload_end])[..] != want_sha {
        return Err(SnapshotError::ChecksumMismatch);
    }
    let mut cur = Cur {
        data: &bytes[8..payload_end],
        pos: 0,
    };
    let version = cur.u16()?;
    if version != SNAPSHOT_VERSION {
        return Err(SnapshotError::UnsupportedVersion(version));
    }
    let flags = cur.u16()?;
    if (flags & !KNOWN_FLAGS_MASK) != 0 {
        return Err(SnapshotError::UnknownFlags(flags));
    }
    let program_sha256 = cur.arr32()?;
    let schema_sha256 = cur.arr32()?;
    let source_target = cur.string()?;
    let source_arch = TargetArch::from_u8(cur.u8()?)
        .ok_or_else(|| SnapshotError::InvalidData("unknown target arch tag".to_owned()))?;
    let header = SnapshotHeader {
        version,
        flags,
        program_sha256,
        schema_sha256,
        source_target,
        source_arch,
        snapshot_id: cur.u64()?,
        parent_snapshot_id: cur.u64()?,
        tick: cur.u64()?,
        virtual_now_ns: cur.u64()?,
        step_count: cur.u64()?,
        seed: cur.u64()?,
        fidelity: ReplayFidelity::from_u8(cur.u8()?)
            .ok_or_else(|| SnapshotError::InvalidData("invalid fidelity tag".to_owned()))?,
        capability_epoch: cur.u64()?,
    };
    let mut counters = RuntimeCounters {
        tick: cur.u64()?,
        steps: cur.u64()?,
        virtual_now_ns: cur.u64()?,
        alloc_count: cur.u64()?,
        alloc_bytes: 0,
        buffer_copies: 0,
        free_count: cur.u64()?,
        drop_count: cur.u64()?,
        max_memory_bytes: cur.u64()?,
        reserved_bytes: cur.u64()?,
        next_heap_id: cur.u64()?,
        next_temp_id: cur.u64()?,
        next_shared_id: cur.u64()?,
        next_fat_ref_id: cur.u64()?,
        next_sync_id: cur.u64()?,
        next_arena_id: cur.u32()?,
        task_id: cur.u32()?,
        last_task_id: cur.u32()?,
    };

    let page_size = cur.u32()?;
    let total_bytes = cur.u64()?;
    let base_snapshot_id = cur.u64()?;
    let content_sha256 = r_opt_sha(&mut cur)?;
    let dirty_pages = r_dirty_pages(&mut cur)?;
    let obj_count = cur.count(MAX_SNAPSHOT_ITEMS, 36)?;
    let mut objects = Vec::with_capacity(obj_count.min(4096));
    for _ in 0..obj_count {
        let alloc_id = cur.u64()?;
        let offset = cur.u64()?;
        let len = cur.u64()?;
        let type_hash = cur.u64()?;
        let rel_count = cur.count(MAX_SNAPSHOT_ITEMS, 17)?;
        let mut relocations = Vec::with_capacity(rel_count.min(256));
        for _ in 0..rel_count {
            let byte_offset = cur.u64()?;
            let target = match cur.u8()? {
                0 => RelocTarget::HeapAlloc(cur.u64()?),
                1 => RelocTarget::TaskFrame {
                    task_id: cur.u64()?,
                    frame: cur.u32()?,
                    local: cur.u32()?,
                },
                2 => RelocTarget::TableHandle {
                    table_id: cur.u32()?,
                    slot: cur.u32()?,
                    gen: cur.u32()?,
                },
                3 => RelocTarget::GpuBuffer(cur.u64()?),
                4 => {
                    let raw = cur.u64()?;
                    let lh = LogicalHandle::unpack(raw).ok_or_else(|| {
                        SnapshotError::RawHandleForbidden("zero logical effect handle".to_owned())
                    })?;
                    RelocTarget::ExternalEffect(lh)
                }
                other => {
                    return Err(SnapshotError::InvalidData(format!(
                        "unknown reloc target tag {other}"
                    )));
                }
            };
            relocations.push(HeapReloc {
                byte_offset,
                target,
            });
        }
        objects.push(HeapObject {
            alloc_id,
            offset,
            len,
            type_hash,
            relocations,
        });
    }
    let heap = HeapSnapshot {
        page_size,
        total_bytes,
        base_snapshot_id,
        dirty_pages,
        objects,
        content_sha256,
    };

    let tcount = cur.count(MAX_SNAPSHOT_ITEMS, 24)?;
    let mut tables = Vec::with_capacity(tcount.min(256));
    for _ in 0..tcount {
        tables.push(r_table(&mut cur, 0)?);
    }
    let gcount = cur.count(MAX_SNAPSHOT_ITEMS, 1)?;
    let mut globals = Vec::with_capacity(gcount.min(4096));
    for _ in 0..gcount {
        globals.push(r_val(&mut cur, 0)?);
    }
    let fcount = cur.count(MAX_SNAPSHOT_ITEMS, 32)?;
    let mut frames = Vec::with_capacity(fcount.min(256));
    for _ in 0..fcount {
        frames.push(r_frame(&mut cur)?);
    }

    let temp_cells = r_val_map(&mut cur)?;
    let heap_cells = r_val_map(&mut cur)?;
    let scount = cur.count(MAX_SNAPSHOT_ITEMS, 25)?;
    let mut shared_cells = BTreeMap::new();
    for _ in 0..scount {
        let k = cur.u64()?;
        let a = cur.u64()?;
        let b = cur.u64()?;
        let v = if cur.bool()? { Some(r_val(&mut cur, 0)?) } else { None };
        shared_cells.insert(k, (a, b, v));
    }
    let bfcount = cur.count(MAX_SNAPSHOT_ITEMS, 9)?;
    let mut borrowed_fat_refs = BTreeMap::new();
    for _ in 0..bfcount {
        let k = cur.u64()?;
        borrowed_fat_refs.insert(k, r_ref(&mut cur, 0)?);
    }
    let fvcount = cur.count(MAX_SNAPSHOT_ITEMS, 12)?;
    let mut fat_cell_vtables = BTreeMap::new();
    for _ in 0..fvcount {
        let k = cur.u64()?;
        fat_cell_vtables.insert(k, cur.u32()?);
    }
    let acount = cur.count(MAX_SNAPSHOT_ITEMS, 10)?;
    let mut atomics = BTreeMap::new();
    for _ in 0..acount {
        let k = cur.u64()?;
        let a = match cur.u8()? {
            0 => AtomicSnapshot::U64(cur.u64()?),
            1 => AtomicSnapshot::Bool(cur.bool()?),
            other => {
                return Err(SnapshotError::InvalidData(format!(
                    "unknown atomic tag {other}"
                )));
            }
        };
        atomics.insert(k, a);
    }
    let ccount = cur.count(MAX_SNAPSHOT_ITEMS, 25)?;
    let mut chans = BTreeMap::new();
    for _ in 0..ccount {
        let k = cur.u64()?;
        let cap = cur.u64()?;
        let closed = cur.bool()?;
        let blen = cur.count(MAX_SNAPSHOT_ITEMS, 1)?;
        let mut buf = Vec::with_capacity(blen.min(1024));
        for _ in 0..blen {
            buf.push(r_val(&mut cur, 0)?);
        }
        let recv_waiters = r_u32_vec(&mut cur)?;
        let slen = cur.count(MAX_SNAPSHOT_ITEMS, 5)?;
        let mut send_waiters = Vec::with_capacity(slen.min(1024));
        for _ in 0..slen {
            let tid = cur.u32()?;
            send_waiters.push((tid, r_val(&mut cur, 0)?));
        }
        chans.insert(
            k,
            PortableChan {
                cap,
                closed,
                buf,
                recv_waiters,
                send_waiters,
            },
        );
    }
    let lcount = cur.count(MAX_SNAPSHOT_ITEMS, 11)?;
    let mut locks = BTreeMap::new();
    for _ in 0..lcount {
        let k = cur.u64()?;
        let locked = cur.bool()?;
        let owner = r_opt_u32(&mut cur)?;
        let value = r_val(&mut cur, 0)?;
        let waiters = r_u32_vec(&mut cur)?;
        locks.insert(
            k,
            PortableLock {
                locked,
                owner,
                value,
                waiters,
            },
        );
    }
    let tscount = cur.count(MAX_SNAPSHOT_ITEMS, 14)?;
    let mut task_scopes = BTreeMap::new();
    for _ in 0..tscount {
        let k = cur.u64()?;
        task_scopes.insert(
            k,
            PortableTaskScope {
                limit: r_opt_u64(&mut cur)?,
                running_limit: r_opt_u64(&mut cur)?,
                failed: cur.u32()? as i32,
            },
        );
    }
    let scheduler = if cur.bool()? { Some(r_sched(&mut cur)?) } else { None };

    let gpub_count = cur.count(MAX_SNAPSHOT_ITEMS, 46)?;
    let mut gpu_buffers = Vec::with_capacity(gpub_count.min(256));
    for _ in 0..gpub_count {
        let buffer_id = cur.u64()?;
        let element_count = cur.u64()?;
        let stride_bytes = cur.u32()?;
        let format = GpuBufferFormat::from_u8(cur.u8()?)
            .ok_or_else(|| SnapshotError::InvalidData("unknown GPU buffer format".to_owned()))?;
        let usage_flags = cur.u32()?;
        let total_bytes = cur.u64()?;
        let math_mode = if cur.bool()? {
            Some(GpuMathModeRecord {
                kernel_name: cur.string()?,
                backend: cur.string()?,
                mode: cur.string()?,
                max_ulps: cur.u32()?,
                device_fingerprint: cur.string()?,
                shader_sha256: cur.string()?,
                proof_sha256: if cur.bool()? { Some(cur.string()?) } else { None },
            })
        } else {
            None
        };
        let page_size = cur.u32()?;
        let base_snapshot_id = cur.u64()?;
        let content_sha256 = r_opt_sha(&mut cur)?;
        let dirty_pages = r_dirty_pages(&mut cur)?;
        gpu_buffers.push(GpuBufferSnapshot {
            buffer_id,
            element_count,
            stride_bytes,
            format,
            usage_flags,
            total_bytes,
            math_mode,
            page_size,
            base_snapshot_id,
            dirty_pages,
            content_sha256,
        });
    }

    let ecount = cur.count(MAX_SNAPSHOT_ITEMS, 18)?;
    let mut effects = Vec::with_capacity(ecount.min(256));
    for _ in 0..ecount {
        let raw_lh = cur.u64()?;
        let logical_handle = LogicalHandle::unpack(raw_lh).ok_or_else(|| {
            SnapshotError::RawHandleForbidden("zero generation or slot in logical handle".to_owned())
        })?;
        let fam_s = cur.string()?;
        let family = ResourceFamily::parse(&fam_s).ok_or_else(|| {
            SnapshotError::InvalidData(format!("unknown resource family `{fam_s}`"))
        })?;
        let kind = r_effect_kind(&mut cur)?;
        let idempotency_key = cur.string()?;
        let state = match cur.u8()? {
            0 => EffectState::Open,
            1 => EffectState::PendingRead,
            2 => EffectState::PendingWrite,
            3 => EffectState::Committed {
                receipt_sha256: cur.arr32()?,
            },
            4 => EffectState::Closed,
            other => {
                return Err(SnapshotError::InvalidData(format!(
                    "unknown effect state tag {other}"
                )));
            }
        };
        let rebind_policy = RebindPolicy::from_u8(cur.u8()?)
            .ok_or_else(|| SnapshotError::InvalidData("unknown rebind policy tag".to_owned()))?;
        effects.push(ExternalEffectRequest {
            logical_handle,
            family,
            kind,
            idempotency_key,
            state,
            rebind_policy,
        });
    }

    let stdout = cur.string()?;
    if cur.data[cur.pos..].starts_with(b"HBY1") {
        cur.pos += 4;
        counters.alloc_bytes = cur.u64()?;
        if counters.alloc_bytes == 0 {
            return Err(SnapshotError::InvalidData("redundant allocation counter".into()));
        }
    }
    if cur.data[cur.pos..].starts_with(b"BCP1") {
        cur.pos += 4;
        counters.buffer_copies = cur.u64()?;
        if counters.buffer_copies == 0 {
            return Err(SnapshotError::InvalidData("redundant copy counter".into()));
        }
    }
    let mut typed_handles = super::PortableHandles::default();
    if cur.data[cur.pos..].starts_with(b"HND1") {
        cur.pos += 4;
        typed_handles.last_key = cur.u64()?;
        if typed_handles.last_key == 0 {
            return Err(SnapshotError::InvalidData("redundant handle registry".into()));
        }
        let count = cur.count(MAX_SNAPSHOT_ITEMS, 13)?;
        for _ in 0..count {
            let key = cur.u64()?;
            let tag = cur.u32()?;
            let value = if cur.bool()? { Some(r_val(&mut cur, 0)?) } else { None };
            if typed_handles.slots.insert(key, (tag, value)).is_some() {
                return Err(SnapshotError::InvalidData("duplicate typed handle".into()));
            }
        }
    }
    if cur.pos != cur.data.len() {
        return Err(SnapshotError::TrailingBytes(cur.data.len() - cur.pos));
    }

    let snap = ProgramSnapshot {
        header,
        counters,
        heap,
        tables,
        globals,
        frames,
        temp_cells,
        heap_cells,
        shared_cells,
        borrowed_fat_refs,
        fat_cell_vtables,
        atomics,
        chans,
        locks,
        typed_handles,
        task_scopes,
        scheduler,
        gpu_buffers,
        effects,
        stdout,
    };
    snap.validate()?;
    Ok(snap)
}

/// Applies an incremental delta snapshot onto a base full snapshot, merging only dirty pages.
pub fn apply_delta_snapshot(
    base: &ProgramSnapshot,
    delta: &ProgramSnapshot,
) -> Result<ProgramSnapshot, SnapshotError> {
    base.validate()?;
    delta.validate()?;
    if base.header.is_delta() {
        return Err(SnapshotError::BaseMismatch(
            "base snapshot must be materialized (non-delta)".to_owned(),
        ));
    }
    if !delta.header.is_delta() || delta.header.parent_snapshot_id != base.header.snapshot_id {
        return Err(SnapshotError::BaseMismatch(format!(
            "delta parent {} != base id {}",
            delta.header.parent_snapshot_id, base.header.snapshot_id
        )));
    }
    if delta.header.program_sha256 != base.header.program_sha256 {
        return Err(SnapshotError::ProgramMismatch);
    }
    if delta.header.schema_sha256 != base.header.schema_sha256 {
        return Err(SnapshotError::SchemaMismatch);
    }
    if delta.header.capability_epoch != base.header.capability_epoch {
        return Err(SnapshotError::EpochMismatch {
            expected: base.header.capability_epoch,
            found: delta.header.capability_epoch,
        });
    }
    if delta.heap.base_snapshot_id != base.header.snapshot_id {
        return Err(SnapshotError::BaseMismatch(format!(
            "delta heap base_snapshot_id {} != base id {}",
            delta.heap.base_snapshot_id, base.header.snapshot_id
        )));
    }
    if delta.heap.total_bytes != base.heap.total_bytes {
        return Err(SnapshotError::BaseMismatch(format!(
            "heap size changed ({} -> {})",
            base.heap.total_bytes, delta.heap.total_bytes
        )));
    }
    let max_total_bytes =
        (crate::snapshot::MAX_SNAPSHOT_PAGES as u64) * (SNAPSHOT_PAGE_SIZE as u64);
    if base.heap.total_bytes > max_total_bytes {
        return Err(SnapshotError::LimitExceeded(format!(
            "heap total_bytes {} exceeds maximum ({max_total_bytes})",
            base.heap.total_bytes
        )));
    }
    let merged_heap_pages = merge_dirty_pages(
        base.heap.total_bytes,
        &base.heap.dirty_pages,
        &delta.heap.dirty_pages,
    )?;
    if let Some(want) = delta.heap.content_sha256 {
        let len = usize::try_from(base.heap.total_bytes)
            .map_err(|_| SnapshotError::LimitExceeded("heap exceeds usize".to_owned()))?;
        let mut materialized = vec![0u8; len];
        crate::snapshot::heap::apply_pages_into(&mut materialized, &merged_heap_pages)?;
        if sha256(&materialized) != want {
            return Err(SnapshotError::ChecksumMismatch);
        }
    }
    let mut merged_gpus = Vec::with_capacity(delta.gpu_buffers.len());
    for g in &delta.gpu_buffers {
        if g.base_snapshot_id == 0 {
            merged_gpus.push(g.clone());
        } else {
            if g.base_snapshot_id != base.header.snapshot_id {
                return Err(SnapshotError::BaseMismatch(format!(
                    "delta GPU buffer {} base_snapshot_id {} != base id {}",
                    g.buffer_id, g.base_snapshot_id, base.header.snapshot_id
                )));
            }
            let bg = base
                .gpu_buffers
                .iter()
                .find(|x| x.buffer_id == g.buffer_id)
                .ok_or_else(|| {
                    SnapshotError::BaseMismatch(format!(
                        "delta GPU buffer {} missing from base snapshot",
                        g.buffer_id
                    ))
                })?;
            if bg.total_bytes != g.total_bytes {
                return Err(SnapshotError::BaseMismatch(format!(
                    "GPU buffer {} size changed ({} -> {})",
                    g.buffer_id, bg.total_bytes, g.total_bytes
                )));
            }
            let pages = merge_dirty_pages(g.total_bytes, &bg.dirty_pages, &g.dirty_pages)?;
            let mut full = g.clone();
            full.base_snapshot_id = 0;
            full.dirty_pages = pages;
            let _ = full.materialize()?;
            merged_gpus.push(full);
        }
    }
    let mut out = delta.clone();
    out.header.flags &= !FLAG_DELTA;
    out.header.parent_snapshot_id = 0;
    out.heap.base_snapshot_id = 0;
    out.heap.dirty_pages = merged_heap_pages;
    out.gpu_buffers = merged_gpus;
    out.validate()?;
    Ok(out)
}

/// Deterministic JSON summary for inspection and agents (omits raw heap/secret payloads).
pub fn encode_snapshot_json(snap: &ProgramSnapshot) -> String {
    let mut out = String::from("{\n");
    let _ = writeln!(out, "  \"format\": \"SLMSNP01\",");
    let _ = writeln!(out, "  \"version\": {},", snap.header.version);
    let _ = writeln!(out, "  \"snapshot_id\": {},", snap.header.snapshot_id);
    let _ = writeln!(
        out,
        "  \"parent_snapshot_id\": {},",
        snap.header.parent_snapshot_id
    );
    let _ = writeln!(out, "  \"portable\": {},", snap.header.is_portable());
    let _ = writeln!(out, "  \"delta\": {},", snap.header.is_delta());
    let _ = writeln!(
        out,
        "  \"secrets_scrubbed\": {},",
        snap.header.secrets_scrubbed()
    );
    let _ = writeln!(out, "  \"source_arch\": \"{}\",", snap.header.source_arch.as_str());
    let _ = writeln!(out, "  \"fidelity\": \"{}\",", snap.header.fidelity.as_str());
    let _ = writeln!(out, "  \"tick\": {},", snap.counters.tick);
    let _ = writeln!(out, "  \"steps\": {},", snap.counters.steps);
    let _ = writeln!(out, "  \"capability_epoch\": {},", snap.header.capability_epoch);
    let _ = writeln!(out, "  \"heap_total_bytes\": {},", snap.heap.total_bytes);
    let _ = writeln!(out, "  \"heap_dirty_pages\": {},", snap.heap.dirty_pages.len());
    let _ = writeln!(out, "  \"heap_objects\": {},", snap.heap.objects.len());
    let _ = writeln!(out, "  \"tables\": {},", snap.tables.len());
    let _ = writeln!(
        out,
        "  \"tasks\": {},",
        snap.scheduler.as_ref().map_or(0, |s| s.tasks.len())
    );
    let _ = writeln!(out, "  \"gpu_buffers\": {},", snap.gpu_buffers.len());
    let _ = writeln!(out, "  \"effects\": {}", snap.effects.len());
    out.push_str("}\n");
    out
}

// ---- Low-level writers ----

fn w_len(n: usize, max: usize, label: &str, out: &mut Vec<u8>) -> Result<(), SnapshotError> {
    if n > max {
        return Err(SnapshotError::LimitExceeded(format!(
            "{label} count {n} exceeds {max}"
        )));
    }
    let u = u32::try_from(n)
        .map_err(|_| SnapshotError::LimitExceeded(format!("{label} count exceeds u32::MAX")))?;
    out.extend_from_slice(&u.to_le_bytes());
    Ok(())
}

fn w_str(s: &str, out: &mut Vec<u8>) -> Result<(), SnapshotError> {
    w_bytes(s.as_bytes(), MAX_SNAPSHOT_STRING_LEN, "string", out)
}

fn w_bytes(b: &[u8], max: usize, label: &str, out: &mut Vec<u8>) -> Result<(), SnapshotError> {
    w_len(b.len(), max, label, out)?;
    out.extend_from_slice(b);
    Ok(())
}

fn w_opt_u32(v: Option<u32>, out: &mut Vec<u8>) {
    match v {
        Some(n) => {
            out.push(1);
            out.extend_from_slice(&n.to_le_bytes());
        }
        None => out.push(0),
    }
}

fn w_opt_u64(v: Option<u64>, out: &mut Vec<u8>) {
    match v {
        Some(n) => {
            out.push(1);
            out.extend_from_slice(&n.to_le_bytes());
        }
        None => out.push(0),
    }
}

fn w_opt_sha(v: &Option<[u8; 32]>, out: &mut Vec<u8>) {
    match v {
        Some(s) => {
            out.push(1);
            out.extend_from_slice(s);
        }
        None => out.push(0),
    }
}

fn w_u32_vec(v: &[u32], out: &mut Vec<u8>) -> Result<(), SnapshotError> {
    w_len(v.len(), MAX_SNAPSHOT_ITEMS, "u32_vec", out)?;
    for &x in v {
        out.extend_from_slice(&x.to_le_bytes());
    }
    Ok(())
}

fn w_u64_vec(v: &[u64], out: &mut Vec<u8>) -> Result<(), SnapshotError> {
    w_len(v.len(), MAX_SNAPSHOT_ITEMS, "u64_vec", out)?;
    for &x in v {
        out.extend_from_slice(&x.to_le_bytes());
    }
    Ok(())
}

fn w_dirty_pages(pages: &[DirtyPage], out: &mut Vec<u8>) -> Result<(), SnapshotError> {
    w_len(pages.len(), MAX_SNAPSHOT_PAGES, "dirty_pages", out)?;
    for dp in pages {
        out.extend_from_slice(&dp.page_index.to_le_bytes());
        w_bytes(&dp.bytes, SNAPSHOT_PAGE_SIZE, "dirty_page", out)?;
    }
    Ok(())
}

fn w_steps(steps: &[PortableRefStep], out: &mut Vec<u8>) -> Result<(), SnapshotError> {
    w_len(steps.len(), MAX_SNAPSHOT_ITEMS, "ref_steps", out)?;
    for s in steps {
        match *s {
            PortableRefStep::Field(f) => {
                out.push(0);
                out.extend_from_slice(&f.to_le_bytes());
            }
            PortableRefStep::Index(i) => {
                out.push(1);
                out.extend_from_slice(&i.to_le_bytes());
            }
            PortableRefStep::Downcast(d) => {
                out.push(2);
                out.extend_from_slice(&d.to_le_bytes());
            }
        }
    }
    Ok(())
}

fn w_ref(rt: &PortableRefTarget, out: &mut Vec<u8>, depth: usize) -> Result<(), SnapshotError> {
    if depth > MAX_VALUE_DEPTH {
        return Err(SnapshotError::LimitExceeded("ref nesting depth".to_owned()));
    }
    match rt {
        PortableRefTarget::StaticBytes { bytes, steps } => {
            out.push(0);
            w_bytes(bytes, MAX_SNAPSHOT_BYTES, "static_bytes", out)?;
            w_steps(steps, out)?;
        }
        PortableRefTarget::Local { frame, local, steps } => {
            out.push(1);
            out.extend_from_slice(&frame.to_le_bytes());
            out.extend_from_slice(&local.to_le_bytes());
            w_steps(steps, out)?;
        }
        PortableRefTarget::TableRow {
            owner,
            slot,
            row_steps,
        } => {
            out.push(2);
            w_ref(owner, out, depth + 1)?;
            out.extend_from_slice(&slot.to_le_bytes());
            w_steps(row_steps, out)?;
        }
        PortableRefTarget::Temp { id, steps } => {
            out.push(3);
            out.extend_from_slice(&id.to_le_bytes());
            w_steps(steps, out)?;
        }
        PortableRefTarget::Heap { alloc_id, steps } => {
            out.push(4);
            out.extend_from_slice(&alloc_id.to_le_bytes());
            w_steps(steps, out)?;
        }
        PortableRefTarget::Shared { handle, steps } => {
            out.push(5);
            out.extend_from_slice(&handle.to_le_bytes());
            w_steps(steps, out)?;
        }
        PortableRefTarget::ColumnSlice {
            owner,
            col_idx,
            steps,
        } => {
            out.push(6);
            w_ref(owner, out, depth + 1)?;
            out.extend_from_slice(&col_idx.to_le_bytes());
            w_steps(steps, out)?;
        }
    }
    Ok(())
}

fn w_col(col: &PortableColumn, out: &mut Vec<u8>, depth: usize) -> Result<(), SnapshotError> {
    match col {
        PortableColumn::Unit(n) => {
            out.push(0);
            out.extend_from_slice(&n.to_le_bytes());
        }
        PortableColumn::Bool(v) => {
            out.push(1);
            w_len(v.len(), MAX_SNAPSHOT_ITEMS, "col_bool", out)?;
            for &b in v {
                out.push(u8::from(b));
            }
        }
        PortableColumn::I32(v) => {
            out.push(2);
            w_len(v.len(), MAX_SNAPSHOT_ITEMS, "col_i32", out)?;
            for &x in v {
                out.extend_from_slice(&x.to_le_bytes());
            }
        }
        PortableColumn::I64(v) => {
            out.push(3);
            w_len(v.len(), MAX_SNAPSHOT_ITEMS, "col_i64", out)?;
            for &x in v {
                out.extend_from_slice(&x.to_le_bytes());
            }
        }
        PortableColumn::U32(v) => {
            out.push(4);
            w_u32_vec(v, out)?;
        }
        PortableColumn::U64(v) => {
            out.push(5);
            w_u64_vec(v, out)?;
        }
        PortableColumn::F32Bits(v) => {
            out.push(6);
            w_u32_vec(v, out)?;
        }
        PortableColumn::F64Bits(v) => {
            out.push(7);
            w_u64_vec(v, out)?;
        }
        PortableColumn::Vec2Bits(v) => {
            out.push(8);
            w_len(v.len(), MAX_SNAPSHOT_ITEMS, "col_vec2", out)?;
            for a in v {
                for &x in a {
                    out.extend_from_slice(&x.to_le_bytes());
                }
            }
        }
        PortableColumn::Vec3Bits(v) => {
            out.push(9);
            w_len(v.len(), MAX_SNAPSHOT_ITEMS, "col_vec3", out)?;
            for a in v {
                for &x in a {
                    out.extend_from_slice(&x.to_le_bytes());
                }
            }
        }
        PortableColumn::Vec4Bits(v) => {
            out.push(10);
            w_len(v.len(), MAX_SNAPSHOT_ITEMS, "col_vec4", out)?;
            for a in v {
                for &x in a {
                    out.extend_from_slice(&x.to_le_bytes());
                }
            }
        }
        PortableColumn::Mat4Bits(v) => {
            out.push(11);
            w_len(v.len(), MAX_SNAPSHOT_ITEMS, "col_mat4", out)?;
            for a in v {
                for &x in a {
                    out.extend_from_slice(&x.to_le_bytes());
                }
            }
        }
        PortableColumn::Generic(v) => {
            out.push(12);
            w_len(v.len(), MAX_SNAPSHOT_ITEMS, "col_generic", out)?;
            for x in v {
                w_val(x, out, depth + 1)?;
            }
        }
    }
    Ok(())
}

fn w_table(t: &PortableTable, out: &mut Vec<u8>, depth: usize) -> Result<(), SnapshotError> {
    out.extend_from_slice(&t.table_id.to_le_bytes());
    out.extend_from_slice(&t.arena_id.to_le_bytes());
    w_opt_u32(t.struct_id, out);
    out.extend_from_slice(&t.capacity.to_le_bytes());
    out.extend_from_slice(&t.alloc_events.to_le_bytes());
    w_len(t.col_names.len(), MAX_SNAPSHOT_ITEMS, "table.cols", out)?;
    for (name, col) in t.col_names.iter().zip(&t.columns) {
        w_str(name, out)?;
        w_col(col, out, depth)?;
    }
    w_len(t.slots.len(), MAX_SNAPSHOT_ITEMS, "table.slots", out)?;
    for s in &t.slots {
        out.extend_from_slice(&s.gen.to_le_bytes());
        out.extend_from_slice(&s.dense_idx.to_le_bytes());
        out.push(u8::from(s.alive) | (u8::from(s.exhausted) << 1));
    }
    w_u32_vec(&t.dense_to_slot, out)?;
    w_u32_vec(&t.free_list, out)?;
    match &t.frozen {
        Some(b) => {
            out.push(1);
            w_bytes(b, MAX_SNAPSHOT_BYTES, "table.frozen", out)?;
        }
        None => out.push(0),
    }
    Ok(())
}

fn w_val(v: &PortableValue, out: &mut Vec<u8>, depth: usize) -> Result<(), SnapshotError> {
    if depth > MAX_VALUE_DEPTH {
        return Err(SnapshotError::LimitExceeded("value nesting depth".to_owned()));
    }
    match v {
        PortableValue::Unit => out.push(0),
        PortableValue::Bool(b) => {
            out.push(1);
            out.push(u8::from(*b));
        }
        PortableValue::I32(x) => {
            out.push(2);
            out.extend_from_slice(&x.to_le_bytes());
        }
        PortableValue::I64(x) => {
            out.push(3);
            out.extend_from_slice(&x.to_le_bytes());
        }
        PortableValue::U32(x) => {
            out.push(4);
            out.extend_from_slice(&x.to_le_bytes());
        }
        PortableValue::U64(x) => {
            out.push(5);
            out.extend_from_slice(&x.to_le_bytes());
        }
        PortableValue::F32Bits(x) => {
            out.push(6);
            out.extend_from_slice(&x.to_le_bytes());
        }
        PortableValue::F64Bits(x) => {
            out.push(7);
            out.extend_from_slice(&x.to_le_bytes());
        }
        PortableValue::Vec2Bits(a) => {
            out.push(8);
            for &x in a {
                out.extend_from_slice(&x.to_le_bytes());
            }
        }
        PortableValue::Vec3Bits(a) => {
            out.push(9);
            for &x in a {
                out.extend_from_slice(&x.to_le_bytes());
            }
        }
        PortableValue::Vec4Bits(a) => {
            out.push(10);
            for &x in a {
                out.extend_from_slice(&x.to_le_bytes());
            }
        }
        PortableValue::Mat4Bits(a) => {
            out.push(11);
            for &x in a {
                out.extend_from_slice(&x.to_le_bytes());
            }
        }
        PortableValue::Struct { id, fields } => {
            out.push(12);
            out.extend_from_slice(&id.to_le_bytes());
            w_len(fields.len(), MAX_SNAPSHOT_ITEMS, "struct.fields", out)?;
            for f in fields {
                w_val(f, out, depth + 1)?;
            }
        }
        PortableValue::Enum {
            id,
            variant,
            payload,
        } => {
            out.push(13);
            out.extend_from_slice(&id.to_le_bytes());
            out.extend_from_slice(&variant.to_le_bytes());
            w_len(payload.len(), MAX_SNAPSHOT_ITEMS, "enum.payload", out)?;
            for p in payload {
                w_val(p, out, depth + 1)?;
            }
        }
        PortableValue::Tuple(elems) => {
            out.push(14);
            w_len(elems.len(), MAX_SNAPSHOT_ITEMS, "tuple", out)?;
            for e in elems {
                w_val(e, out, depth + 1)?;
            }
        }
        PortableValue::Array(elems) => {
            out.push(15);
            w_len(elems.len(), MAX_SNAPSHOT_ITEMS, "array", out)?;
            for e in elems {
                w_val(e, out, depth + 1)?;
            }
        }
        PortableValue::Table(t) => {
            t.validate()?;
            out.push(16);
            w_table(t, out, depth + 1)?;
        }
        PortableValue::Columns(c) => {
            c.validate()?;
            out.push(17);
            w_opt_u32(c.struct_id, out);
            out.extend_from_slice(&c.len.to_le_bytes());
            out.extend_from_slice(&c.capacity.to_le_bytes());
            w_len(c.col_names.len(), MAX_SNAPSHOT_ITEMS, "columns.cols", out)?;
            for (name, col) in c.col_names.iter().zip(&c.columns) {
                w_str(name, out)?;
                w_col(col, out, depth + 1)?;
            }
        }
        PortableValue::ColumnsView { owner, fields, len } => {
            out.push(18);
            w_ref(owner, out, depth + 1)?;
            w_u32_vec(fields, out)?;
            out.extend_from_slice(&len.to_le_bytes());
        }
        PortableValue::Handle {
            table_id,
            slot,
            gen,
        } => {
            out.push(19);
            out.extend_from_slice(&table_id.to_le_bytes());
            out.extend_from_slice(&slot.to_le_bytes());
            out.extend_from_slice(&gen.to_le_bytes());
        }
        PortableValue::Func(fid) => {
            out.push(20);
            out.extend_from_slice(&fid.to_le_bytes());
        }
        PortableValue::Ref(rt) => {
            out.push(21);
            w_ref(rt, out, depth + 1)?;
        }
        PortableValue::Slice { target, start, len } => {
            out.push(22);
            w_ref(target, out, depth + 1)?;
            out.extend_from_slice(&start.to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
        }
    }
    Ok(())
}

fn w_val_map(m: &BTreeMap<u64, PortableValue>, out: &mut Vec<u8>) -> Result<(), SnapshotError> {
    w_len(m.len(), MAX_SNAPSHOT_ITEMS, "val_map", out)?;
    for (&k, v) in m {
        out.extend_from_slice(&k.to_le_bytes());
        w_val(v, out, 0)?;
    }
    Ok(())
}

fn w_place(p: &PortablePlace, out: &mut Vec<u8>) -> Result<(), SnapshotError> {
    out.extend_from_slice(&p.local.to_le_bytes());
    w_len(p.projections.len(), MAX_SNAPSHOT_ITEMS, "place.projs", out)?;
    for pr in &p.projections {
        match *pr {
            PortableProjection::Field(i) => {
                out.push(0);
                out.extend_from_slice(&i.to_le_bytes());
            }
            PortableProjection::Index(i) => {
                out.push(1);
                out.extend_from_slice(&i.to_le_bytes());
            }
            PortableProjection::Downcast(i) => {
                out.push(2);
                out.extend_from_slice(&i.to_le_bytes());
            }
            PortableProjection::Deref => out.push(3),
        }
    }
    Ok(())
}

fn w_opt_place(p: &Option<PortablePlace>, out: &mut Vec<u8>) -> Result<(), SnapshotError> {
    match p {
        Some(pl) => {
            out.push(1);
            w_place(pl, out)?;
        }
        None => out.push(0),
    }
    Ok(())
}

fn w_frame(fr: &PortableFrame, out: &mut Vec<u8>) -> Result<(), SnapshotError> {
    out.extend_from_slice(&fr.func_id.to_le_bytes());
    out.extend_from_slice(&fr.invocation.to_le_bytes());
    out.extend_from_slice(&fr.span_file.to_le_bytes());
    out.extend_from_slice(&fr.span_start.to_le_bytes());
    out.extend_from_slice(&fr.span_end.to_le_bytes());
    out.extend_from_slice(&fr.block.to_le_bytes());
    out.extend_from_slice(&fr.stmt_idx.to_le_bytes());
    w_opt_place(&fr.dst, out)?;
    out.extend_from_slice(&fr.ret_block.to_le_bytes());
    out.push(u8::from(fr.is_boundary));
    w_len(fr.locals.len(), MAX_SNAPSHOT_ITEMS, "frame.locals", out)?;
    for l in &fr.locals {
        match l {
            Some(v) => {
                out.push(1);
                w_val(v, out, 0)?;
            }
            None => out.push(0),
        }
    }
    Ok(())
}

fn w_cref(cr: &PortableCompactRef, out: &mut Vec<u8>) -> Result<(), SnapshotError> {
    match cr {
        PortableCompactRef::Local { frame, local } => {
            out.push(0);
            out.extend_from_slice(&frame.to_le_bytes());
            out.extend_from_slice(&local.to_le_bytes());
        }
        PortableCompactRef::Heap(id) => {
            out.push(1);
            out.extend_from_slice(&id.to_le_bytes());
        }
        PortableCompactRef::Temp(id) => {
            out.push(2);
            out.extend_from_slice(&id.to_le_bytes());
        }
        PortableCompactRef::Full(rt) => {
            out.push(3);
            w_ref(rt, out, 0)?;
        }
    }
    Ok(())
}

fn w_sched(s: &PortableScheduler, out: &mut Vec<u8>) -> Result<(), SnapshotError> {
    out.extend_from_slice(&s.root_task.to_le_bytes());
    out.extend_from_slice(&s.active_task.to_le_bytes());
    w_len(s.tasks.len(), MAX_SNAPSHOT_ITEMS, "sched.tasks", out)?;
    for (&tid, t) in &s.tasks {
        out.extend_from_slice(&tid.to_le_bytes());
        out.extend_from_slice(&t.task_id.to_le_bytes());
        w_opt_u32(t.parent, out);
        w_opt_u64(t.scope_id, out);
        out.extend_from_slice(&t.base_depth.to_le_bytes());
        out.extend_from_slice(&t.top_depth.to_le_bytes());
        out.push(
            u8::from(t.started)
                | (u8::from(t.terminal) << 1)
                | (u8::from(t.cancelled) << 2)
                | (u8::from(t.is_slot_priority) << 3),
        );
        out.push(t.wait_kind);
        match &t.saved_frames {
            Some(cf) => {
                out.push(1);
                out.extend_from_slice(&cf.frame_count.to_le_bytes());
                w_bytes(&cf.bytes, MAX_SNAPSHOT_BYTES, "saved_frames", out)?;
                match &cf.cold {
                    Some(c) => {
                        out.push(1);
                        w_len(c.values.len(), MAX_SNAPSHOT_ITEMS, "cold.values", out)?;
                        for v in &c.values {
                            w_val(v, out, 0)?;
                        }
                        w_len(c.places.len(), MAX_SNAPSHOT_ITEMS, "cold.places", out)?;
                        for p in &c.places {
                            w_place(p, out)?;
                        }
                    }
                    None => out.push(0),
                }
            }
            None => out.push(0),
        }
        match &t.wait {
            Some(w) => {
                out.push(1);
                out.push(w.kind);
                out.extend_from_slice(&w.target.to_le_bytes());
                out.extend_from_slice(&w.deadline_ns.to_le_bytes());
                w_opt_u32(w.dst, out);
                w_opt_place(&w.dst_spill, out)?;
                out.extend_from_slice(&w.next.to_le_bytes());
                out.extend_from_slice(&w.span_file.to_le_bytes());
                out.extend_from_slice(&w.span_start.to_le_bytes());
                out.extend_from_slice(&w.span_end.to_le_bytes());
                match &w.payload {
                    PortableWaitPayload::ChanRecv { out_ref } => {
                        out.push(0);
                        w_cref(out_ref, out)?;
                    }
                    PortableWaitPayload::ChanSend { rej_ref } => {
                        out.push(1);
                        w_cref(rej_ref, out)?;
                    }
                    PortableWaitPayload::LockAcquire => out.push(2),
                    PortableWaitPayload::LockWith { callback, extra } => {
                        out.push(3);
                        out.extend_from_slice(&callback.to_le_bytes());
                        out.extend_from_slice(&extra.to_le_bytes());
                    }
                    PortableWaitPayload::Socket(a) => {
                        out.push(4);
                        w_str(&a.cap, out)?;
                        w_str(&a.method, out)?;
                        w_str(&a.call_method, out)?;
                        w_len(a.call_args.len(), MAX_SNAPSHOT_ITEMS, "sock.args", out)?;
                        for v in &a.call_args {
                            w_val(v, out, 0)?;
                        }
                        match &a.slice_target {
                            Some((r, st, ln)) => {
                                out.push(1);
                                w_cref(r, out)?;
                                out.extend_from_slice(&st.to_le_bytes());
                                out.extend_from_slice(&ln.to_le_bytes());
                            }
                            None => out.push(0),
                        }
                    }
                    PortableWaitPayload::NetWait(n) => {
                        out.push(5);
                        out.extend_from_slice(&n.listener.to_le_bytes());
                        w_u64_vec(&n.streams, out)?;
                        out.extend_from_slice(&n.chan.to_le_bytes());
                        out.push(u8::from(n.chan_open));
                        w_cref(&n.out_stream, out)?;
                        w_cref(&n.out_ready, out)?;
                        w_cref(&n.out_msg, out)?;
                    }
                    PortableWaitPayload::Slot(sl) => {
                        out.push(6);
                        out.extend_from_slice(&sl.task_fn.to_le_bytes());
                        w_opt_u32(sl.on_cancel, out);
                        w_opt_u32(sl.discard, out);
                        out.extend_from_slice(&sl.context.to_le_bytes());
                    }
                    PortableWaitPayload::Join => out.push(7),
                    PortableWaitPayload::Select(chans) => {
                        out.push(8);
                        out.extend_from_slice(&(chans.len() as u32).to_le_bytes());
                        for ch in chans {
                            out.extend_from_slice(&ch.to_le_bytes());
                        }
                    }
                }
            }
            None => out.push(0),
        }
        match &t.committed {
            Some(o) => {
                out.push(1);
                match o {
                    PortableWaitOutcome::RecvItem(v) => {
                        out.push(0);
                        w_val(v, out, 0)?;
                    }
                    PortableWaitOutcome::RecvClosed => out.push(1),
                    PortableWaitOutcome::RecvTimedOut => out.push(2),
                    PortableWaitOutcome::RecvCancelled => out.push(3),
                    PortableWaitOutcome::SendOk => out.push(4),
                    PortableWaitOutcome::SendClosed(v) => {
                        out.push(5);
                        w_val(v, out, 0)?;
                    }
                    PortableWaitOutcome::SendTimedOut(v) => {
                        out.push(6);
                        w_val(v, out, 0)?;
                    }
                    PortableWaitOutcome::SendCancelled(v) => {
                        out.push(7);
                        w_val(v, out, 0)?;
                    }
                    PortableWaitOutcome::LockGranted => out.push(8),
                    PortableWaitOutcome::ScopeJoined(rc) => {
                        out.push(9);
                        out.extend_from_slice(&rc.to_le_bytes());
                    }
                    PortableWaitOutcome::SlotAdmitted(h) => {
                        out.push(10);
                        out.extend_from_slice(&h.to_le_bytes());
                    }
                    PortableWaitOutcome::SocketDoneOk(v) => {
                        out.push(11);
                        w_val(v, out, 0)?;
                    }
                    PortableWaitOutcome::SocketDoneTrap(code) => {
                        out.push(12);
                        out.extend_from_slice(&code.to_le_bytes());
                    }
                    PortableWaitOutcome::NetWaitDone(c) => {
                        out.push(13);
                        out.extend_from_slice(&c.to_le_bytes());
                    }
                    PortableWaitOutcome::TimerFired => out.push(14),
                    PortableWaitOutcome::ChanSelectReady(idx) => {
                        out.push(15);
                        out.extend_from_slice(&idx.to_le_bytes());
                    }
                }
            }
            None => out.push(0),
        }
        match &t.pending_start {
            Some(p) => {
                out.push(1);
                out.extend_from_slice(&p.func_id.to_le_bytes());
                out.extend_from_slice(&p.context.to_le_bytes());
                w_opt_u32(p.on_cancel, out);
                w_opt_u32(p.discard, out);
            }
            None => out.push(0),
        }
        match &t.lock_guards {
            Some(gs) => {
                out.push(1);
                w_len(gs.len(), MAX_SNAPSHOT_ITEMS, "lock_guards", out)?;
                for g in gs {
                    out.extend_from_slice(&g.lock_id.to_le_bytes());
                    out.extend_from_slice(&g.heap_id.to_le_bytes());
                    out.extend_from_slice(&g.frame_depth.to_le_bytes());
                    w_opt_u32(g.caller_dst_local, out);
                    w_opt_place(&g.caller_dst_spill, out)?;
                    out.extend_from_slice(&g.caller_next.to_le_bytes());
                    out.extend_from_slice(&g.span_file.to_le_bytes());
                    out.extend_from_slice(&g.span_start.to_le_bytes());
                    out.extend_from_slice(&g.span_end.to_le_bytes());
                }
            }
            None => out.push(0),
        }
        w_opt_u32(t.pending_trap.map(|x| x as u32), out);
        out.extend_from_slice(&t.polled_at_gen.to_le_bytes());
    }
    w_len(s.scopes.len(), MAX_SNAPSHOT_ITEMS, "sched.scopes", out)?;
    for (&sid, sc) in &s.scopes {
        out.extend_from_slice(&sid.to_le_bytes());
        out.extend_from_slice(&sc.owner_task.to_le_bytes());
        w_opt_u64(sc.limit, out);
        w_opt_u64(sc.running_limit, out);
        out.extend_from_slice(&sc.live.to_le_bytes());
        out.extend_from_slice(&sc.admitted.to_le_bytes());
        out.push(u8::from(sc.cancelled));
        w_len(sc.traps.len(), MAX_SNAPSHOT_ITEMS, "scope.traps", out)?;
        for (&t, &rc) in &sc.traps {
            out.extend_from_slice(&t.to_le_bytes());
            out.extend_from_slice(&rc.to_le_bytes());
        }
        w_u32_vec(&sc.child_tasks, out)?;
        w_u32_vec(&sc.pending_admission, out)?;
        w_u32_vec(&sc.join_waiters, out)?;
        w_len(sc.cleanups.len(), MAX_SNAPSHOT_ITEMS, "scope.cleanups", out)?;
        for &(t, f, ctx) in &sc.cleanups {
            out.extend_from_slice(&t.to_le_bytes());
            out.extend_from_slice(&f.to_le_bytes());
            out.extend_from_slice(&ctx.to_le_bytes());
        }
        out.push(u8::from(sc.cleanups_run));
    }
    w_u32_vec(&s.ready, out)?;
    w_u32_vec(&s.priority_ready, out)?;
    w_len(s.timers.len(), MAX_SNAPSHOT_ITEMS, "sched.timers", out)?;
    for &(dl, tid, k) in &s.timers {
        out.extend_from_slice(&dl.to_le_bytes());
        out.extend_from_slice(&tid.to_le_bytes());
        out.push(k);
    }
    w_u32_vec(&s.net_waiters, out)?;
    w_len(s.chan_net_waiters.len(), MAX_SNAPSHOT_ITEMS, "sched.chan_net", out)?;
    for (&cid, ts) in &s.chan_net_waiters {
        out.extend_from_slice(&cid.to_le_bytes());
        w_u32_vec(ts, out)?;
    }
    out.extend_from_slice(&s.net_progress_gen.to_le_bytes());
    w_u32_vec(&s.quantum_yielded, out)?;
    out.extend_from_slice(&s.virtual_now_ns.to_le_bytes());
    out.extend_from_slice(&s.yield_quantum.to_le_bytes());
    out.extend_from_slice(&s.next_inline_scope.to_le_bytes());
    out.push(u8::from(s.resume_active));
    out.extend_from_slice(&s.quantum_end.to_le_bytes());
    Ok(())
}

fn w_effect_kind(k: &ExternalEffectKind, out: &mut Vec<u8>) -> Result<(), SnapshotError> {
    match k {
        ExternalEffectKind::File {
            path_key,
            mode,
            cursor,
            content_sha256,
        } => {
            out.push(0);
            w_str(path_key, out)?;
            out.push(*mode as u8);
            out.extend_from_slice(&cursor.to_le_bytes());
            w_opt_sha(content_sha256, out);
        }
        ExternalEffectKind::TcpListen { bind_addr, backlog } => {
            out.push(1);
            w_str(bind_addr, out)?;
            out.extend_from_slice(&backlog.to_le_bytes());
        }
        ExternalEffectKind::TcpStream {
            peer_key,
            local_key,
            protocol,
            tls_sni,
            pending_read_len,
        } => {
            out.push(2);
            w_str(peer_key, out)?;
            match local_key {
                Some(s) => {
                    out.push(1);
                    w_str(s, out)?;
                }
                None => out.push(0),
            }
            w_str(protocol, out)?;
            match tls_sni {
                Some(s) => {
                    out.push(1);
                    w_str(s, out)?;
                }
                None => out.push(0),
            }
            out.extend_from_slice(&pending_read_len.to_le_bytes());
        }
        ExternalEffectKind::HttpRequest {
            method,
            target,
            request_id,
            headers_sha256,
        } => {
            out.push(3);
            w_str(method, out)?;
            w_str(target, out)?;
            out.extend_from_slice(&request_id.to_le_bytes());
            out.extend_from_slice(headers_sha256);
        }
        ExternalEffectKind::DatabaseConn {
            dsn_key,
            tx_epoch,
            read_only,
        } => {
            out.push(4);
            w_str(dsn_key, out)?;
            out.extend_from_slice(&tx_epoch.to_le_bytes());
            out.push(u8::from(*read_only));
        }
        ExternalEffectKind::TimerSource {
            virtual_epoch_ns,
            interval_ns,
        } => {
            out.push(5);
            out.extend_from_slice(&virtual_epoch_ns.to_le_bytes());
            w_opt_u64(*interval_ns, out);
        }
        ExternalEffectKind::RandomStream {
            seed,
            consumed_bytes,
        } => {
            out.push(6);
            out.extend_from_slice(&seed.to_le_bytes());
            out.extend_from_slice(&consumed_bytes.to_le_bytes());
        }
        ExternalEffectKind::Custom {
            capability,
            operation,
            args_payload,
        } => {
            out.push(7);
            w_str(capability, out)?;
            w_str(operation, out)?;
            w_bytes(args_payload, MAX_SNAPSHOT_BYTES, "effect.args", out)?;
        }
    }
    Ok(())
}

// ---- Low-level bounded readers ----

struct Cur<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cur<'a> {
    fn take(&mut self, n: usize, ctx: &'static str) -> Result<&'a [u8], SnapshotError> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or(SnapshotError::Truncated(ctx))?;
        let slice = self
            .data
            .get(self.pos..end)
            .ok_or(SnapshotError::Truncated(ctx))?;
        self.pos = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, SnapshotError> {
        Ok(self.take(1, "u8")?[0])
    }

    fn bool(&mut self) -> Result<bool, SnapshotError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            other => Err(SnapshotError::InvalidData(format!(
                "invalid bool byte {other}"
            ))),
        }
    }

    fn u16(&mut self) -> Result<u16, SnapshotError> {
        let b = self.take(2, "u16")?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, SnapshotError> {
        let b = self.take(4, "u32")?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self) -> Result<u64, SnapshotError> {
        let b = self.take(8, "u64")?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn arr32(&mut self) -> Result<[u8; 32], SnapshotError> {
        let mut out = [0u8; 32];
        out.copy_from_slice(self.take(32, "sha256")?);
        Ok(out)
    }

    fn count(&mut self, max: usize, min_bytes_per_elem: usize) -> Result<usize, SnapshotError> {
        let n = self.u32()? as usize;
        if n > max {
            return Err(SnapshotError::LimitExceeded(format!(
                "count {n} exceeds limit {max}"
            )));
        }
        let rem = self.data.len().saturating_sub(self.pos);
        if min_bytes_per_elem > 0 && n > rem / min_bytes_per_elem {
            return Err(SnapshotError::Truncated("collection count exceeds remaining bytes"));
        }
        Ok(n)
    }

    fn bytes(&mut self, max: usize) -> Result<Vec<u8>, SnapshotError> {
        let n = self.count(max, 1)?;
        Ok(self.take(n, "bytes")?.to_vec())
    }

    fn string(&mut self) -> Result<String, SnapshotError> {
        let b = self.bytes(MAX_SNAPSHOT_STRING_LEN)?;
        String::from_utf8(b)
            .map_err(|_| SnapshotError::InvalidData("invalid UTF-8 in snapshot string".to_owned()))
    }
}

fn r_opt_u32(cur: &mut Cur<'_>) -> Result<Option<u32>, SnapshotError> {
    if cur.bool()? { Ok(Some(cur.u32()?)) } else { Ok(None) }
}
fn r_opt_u64(cur: &mut Cur<'_>) -> Result<Option<u64>, SnapshotError> {
    if cur.bool()? { Ok(Some(cur.u64()?)) } else { Ok(None) }
}
fn r_opt_sha(cur: &mut Cur<'_>) -> Result<Option<[u8; 32]>, SnapshotError> {
    if cur.bool()? { Ok(Some(cur.arr32()?)) } else { Ok(None) }
}
fn r_u32_vec(cur: &mut Cur<'_>) -> Result<Vec<u32>, SnapshotError> {
    let n = cur.count(MAX_SNAPSHOT_ITEMS, 4)?;
    let mut out = Vec::with_capacity(n.min(4096));
    for _ in 0..n {
        out.push(cur.u32()?);
    }
    Ok(out)
}
fn r_u64_vec(cur: &mut Cur<'_>) -> Result<Vec<u64>, SnapshotError> {
    let n = cur.count(MAX_SNAPSHOT_ITEMS, 8)?;
    let mut out = Vec::with_capacity(n.min(4096));
    for _ in 0..n {
        out.push(cur.u64()?);
    }
    Ok(out)
}
fn r_dirty_pages(cur: &mut Cur<'_>) -> Result<Vec<DirtyPage>, SnapshotError> {
    let n = cur.count(MAX_SNAPSHOT_PAGES, 8)?;
    let mut out = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        out.push(DirtyPage {
            page_index: cur.u32()?,
            bytes: cur.bytes(SNAPSHOT_PAGE_SIZE)?,
        });
    }
    Ok(out)
}
fn r_steps(cur: &mut Cur<'_>) -> Result<Vec<PortableRefStep>, SnapshotError> {
    let n = cur.count(MAX_SNAPSHOT_ITEMS, 5)?;
    let mut out = Vec::with_capacity(n.min(64));
    for _ in 0..n {
        out.push(match cur.u8()? {
            0 => PortableRefStep::Field(cur.u32()?),
            1 => PortableRefStep::Index(cur.u64()?),
            2 => PortableRefStep::Downcast(cur.u32()?),
            other => {
                return Err(SnapshotError::InvalidData(format!(
                    "unknown ref step tag {other}"
                )));
            }
        });
    }
    Ok(out)
}
fn r_ref(cur: &mut Cur<'_>, depth: usize) -> Result<PortableRefTarget, SnapshotError> {
    if depth > MAX_VALUE_DEPTH {
        return Err(SnapshotError::LimitExceeded("ref nesting depth".to_owned()));
    }
    Ok(match cur.u8()? {
        0 => PortableRefTarget::StaticBytes {
            bytes: cur.bytes(MAX_SNAPSHOT_BYTES)?,
            steps: r_steps(cur)?,
        },
        1 => PortableRefTarget::Local {
            frame: cur.u64()?,
            local: cur.u32()?,
            steps: r_steps(cur)?,
        },
        2 => PortableRefTarget::TableRow {
            owner: Box::new(r_ref(cur, depth + 1)?),
            slot: cur.u32()?,
            row_steps: r_steps(cur)?,
        },
        3 => PortableRefTarget::Temp {
            id: cur.u64()?,
            steps: r_steps(cur)?,
        },
        4 => PortableRefTarget::Heap {
            alloc_id: cur.u64()?,
            steps: r_steps(cur)?,
        },
        5 => PortableRefTarget::Shared {
            handle: cur.u64()?,
            steps: r_steps(cur)?,
        },
        6 => PortableRefTarget::ColumnSlice {
            owner: Box::new(r_ref(cur, depth + 1)?),
            col_idx: cur.u32()?,
            steps: r_steps(cur)?,
        },
        other => {
            return Err(SnapshotError::InvalidData(format!(
                "unknown ref target tag {other}"
            )));
        }
    })
}
fn r_col(cur: &mut Cur<'_>, depth: usize) -> Result<PortableColumn, SnapshotError> {
    Ok(match cur.u8()? {
        0 => PortableColumn::Unit(cur.u32()?),
        1 => {
            let n = cur.count(MAX_SNAPSHOT_ITEMS, 1)?;
            let mut v = Vec::with_capacity(n.min(4096));
            for _ in 0..n {
                v.push(cur.bool()?);
            }
            PortableColumn::Bool(v)
        }
        2 => {
            let n = cur.count(MAX_SNAPSHOT_ITEMS, 4)?;
            let mut v = Vec::with_capacity(n.min(4096));
            for _ in 0..n {
                v.push(cur.u32()? as i32);
            }
            PortableColumn::I32(v)
        }
        3 => {
            let n = cur.count(MAX_SNAPSHOT_ITEMS, 8)?;
            let mut v = Vec::with_capacity(n.min(4096));
            for _ in 0..n {
                v.push(cur.u64()? as i64);
            }
            PortableColumn::I64(v)
        }
        4 => PortableColumn::U32(r_u32_vec(cur)?),
        5 => PortableColumn::U64(r_u64_vec(cur)?),
        6 => PortableColumn::F32Bits(r_u32_vec(cur)?),
        7 => PortableColumn::F64Bits(r_u64_vec(cur)?),
        8 => {
            let n = cur.count(MAX_SNAPSHOT_ITEMS, 8)?;
            let mut v = Vec::with_capacity(n.min(1024));
            for _ in 0..n {
                v.push([cur.u32()?, cur.u32()?]);
            }
            PortableColumn::Vec2Bits(v)
        }
        9 => {
            let n = cur.count(MAX_SNAPSHOT_ITEMS, 12)?;
            let mut v = Vec::with_capacity(n.min(1024));
            for _ in 0..n {
                v.push([cur.u32()?, cur.u32()?, cur.u32()?]);
            }
            PortableColumn::Vec3Bits(v)
        }
        10 => {
            let n = cur.count(MAX_SNAPSHOT_ITEMS, 16)?;
            let mut v = Vec::with_capacity(n.min(1024));
            for _ in 0..n {
                v.push([cur.u32()?, cur.u32()?, cur.u32()?, cur.u32()?]);
            }
            PortableColumn::Vec4Bits(v)
        }
        11 => {
            let n = cur.count(MAX_SNAPSHOT_ITEMS, 64)?;
            let mut v = Vec::with_capacity(n.min(256));
            for _ in 0..n {
                let mut m = [0u32; 16];
                for x in &mut m {
                    *x = cur.u32()?;
                }
                v.push(m);
            }
            PortableColumn::Mat4Bits(v)
        }
        12 => {
            let n = cur.count(MAX_SNAPSHOT_ITEMS, 1)?;
            let mut v = Vec::with_capacity(n.min(1024));
            for _ in 0..n {
                v.push(r_val(cur, depth + 1)?);
            }
            PortableColumn::Generic(v)
        }
        other => {
            return Err(SnapshotError::InvalidData(format!(
                "unknown column tag {other}"
            )));
        }
    })
}
fn r_table(cur: &mut Cur<'_>, depth: usize) -> Result<PortableTable, SnapshotError> {
    let table_id = cur.u32()?;
    let arena_id = cur.u32()?;
    let struct_id = r_opt_u32(cur)?;
    let capacity = cur.u32()?;
    let alloc_events = cur.u64()?;
    let ccount = cur.count(MAX_SNAPSHOT_ITEMS, 5)?;
    let mut col_names = Vec::with_capacity(ccount.min(128));
    let mut columns = Vec::with_capacity(ccount.min(128));
    for _ in 0..ccount {
        col_names.push(cur.string()?);
        columns.push(r_col(cur, depth)?);
    }
    let scount = cur.count(MAX_SNAPSHOT_ITEMS, 9)?;
    let mut slots = Vec::with_capacity(scount.min(4096));
    for _ in 0..scount {
        let gen = cur.u32()?;
        let dense_idx = cur.u32()?;
        let flags = cur.u8()?;
        if (flags & !0b11) != 0 {
            return Err(SnapshotError::InvalidData(format!(
                "invalid slot flags 0x{flags:02x}"
            )));
        }
        slots.push(PortableSlotEntry {
            gen,
            dense_idx,
            alive: (flags & 1) != 0,
            exhausted: (flags & 2) != 0,
        });
    }
    let dense_to_slot = r_u32_vec(cur)?;
    let free_list = r_u32_vec(cur)?;
    let frozen = if cur.bool()? {
        Some(cur.bytes(MAX_SNAPSHOT_BYTES)?)
    } else {
        None
    };
    let t = PortableTable {
        table_id,
        arena_id,
        struct_id,
        col_names,
        columns,
        slots,
        dense_to_slot,
        free_list,
        capacity,
        alloc_events,
        frozen,
    };
    t.validate()?;
    Ok(t)
}
fn r_val(cur: &mut Cur<'_>, depth: usize) -> Result<PortableValue, SnapshotError> {
    if depth > MAX_VALUE_DEPTH {
        return Err(SnapshotError::LimitExceeded("value nesting depth".to_owned()));
    }
    Ok(match cur.u8()? {
        0 => PortableValue::Unit,
        1 => PortableValue::Bool(cur.bool()?),
        2 => PortableValue::I32(cur.u32()? as i32),
        3 => PortableValue::I64(cur.u64()? as i64),
        4 => PortableValue::U32(cur.u32()?),
        5 => PortableValue::U64(cur.u64()?),
        6 => PortableValue::F32Bits(cur.u32()?),
        7 => PortableValue::F64Bits(cur.u64()?),
        8 => PortableValue::Vec2Bits([cur.u32()?, cur.u32()?]),
        9 => PortableValue::Vec3Bits([cur.u32()?, cur.u32()?, cur.u32()?]),
        10 => PortableValue::Vec4Bits([cur.u32()?, cur.u32()?, cur.u32()?, cur.u32()?]),
        11 => {
            let mut m = [0u32; 16];
            for x in &mut m {
                *x = cur.u32()?;
            }
            PortableValue::Mat4Bits(m)
        }
        12 => {
            let id = cur.u32()?;
            let n = cur.count(MAX_SNAPSHOT_ITEMS, 1)?;
            let mut fields = Vec::with_capacity(n.min(256));
            for _ in 0..n {
                fields.push(r_val(cur, depth + 1)?);
            }
            PortableValue::Struct { id, fields }
        }
        13 => {
            let id = cur.u32()?;
            let variant = cur.u32()?;
            let n = cur.count(MAX_SNAPSHOT_ITEMS, 1)?;
            let mut payload = Vec::with_capacity(n.min(256));
            for _ in 0..n {
                payload.push(r_val(cur, depth + 1)?);
            }
            PortableValue::Enum {
                id,
                variant,
                payload,
            }
        }
        14 => {
            let n = cur.count(MAX_SNAPSHOT_ITEMS, 1)?;
            let mut v = Vec::with_capacity(n.min(256));
            for _ in 0..n {
                v.push(r_val(cur, depth + 1)?);
            }
            PortableValue::Tuple(v)
        }
        15 => {
            let n = cur.count(MAX_SNAPSHOT_ITEMS, 1)?;
            let mut v = Vec::with_capacity(n.min(256));
            for _ in 0..n {
                v.push(r_val(cur, depth + 1)?);
            }
            PortableValue::Array(v)
        }
        16 => PortableValue::Table(r_table(cur, depth + 1)?),
        17 => {
            let struct_id = r_opt_u32(cur)?;
            let len = cur.u32()?;
            let capacity = cur.u32()?;
            let ccount = cur.count(MAX_SNAPSHOT_ITEMS, 5)?;
            let mut col_names = Vec::with_capacity(ccount.min(128));
            let mut columns = Vec::with_capacity(ccount.min(128));
            for _ in 0..ccount {
                col_names.push(cur.string()?);
                columns.push(r_col(cur, depth + 1)?);
            }
            let c = PortableColumns {
                struct_id,
                col_names,
                columns,
                len,
                capacity,
            };
            c.validate()?;
            PortableValue::Columns(c)
        }
        18 => PortableValue::ColumnsView {
            owner: Box::new(r_ref(cur, depth + 1)?),
            fields: r_u32_vec(cur)?,
            len: cur.u32()?,
        },
        19 => PortableValue::Handle {
            table_id: cur.u32()?,
            slot: cur.u32()?,
            gen: cur.u32()?,
        },
        20 => PortableValue::Func(cur.u32()?),
        21 => PortableValue::Ref(r_ref(cur, depth + 1)?),
        22 => PortableValue::Slice {
            target: r_ref(cur, depth + 1)?,
            start: cur.u64()?,
            len: cur.u64()?,
        },
        other => {
            return Err(SnapshotError::InvalidData(format!(
                "unknown value tag {other}"
            )));
        }
    })
}
fn r_val_map(cur: &mut Cur<'_>) -> Result<BTreeMap<u64, PortableValue>, SnapshotError> {
    let n = cur.count(MAX_SNAPSHOT_ITEMS, 9)?;
    let mut out = BTreeMap::new();
    for _ in 0..n {
        let k = cur.u64()?;
        out.insert(k, r_val(cur, 0)?);
    }
    Ok(out)
}
fn r_place(cur: &mut Cur<'_>) -> Result<PortablePlace, SnapshotError> {
    let local = cur.u32()?;
    let n = cur.count(MAX_SNAPSHOT_ITEMS, 1)?;
    let mut projections = Vec::with_capacity(n.min(64));
    for _ in 0..n {
        projections.push(match cur.u8()? {
            0 => PortableProjection::Field(cur.u32()?),
            1 => PortableProjection::Index(cur.u32()?),
            2 => PortableProjection::Downcast(cur.u32()?),
            3 => PortableProjection::Deref,
            other => {
                return Err(SnapshotError::InvalidData(format!(
                    "unknown projection tag {other}"
                )));
            }
        });
    }
    Ok(PortablePlace { local, projections })
}
fn r_opt_place(cur: &mut Cur<'_>) -> Result<Option<PortablePlace>, SnapshotError> {
    if cur.bool()? { Ok(Some(r_place(cur)?)) } else { Ok(None) }
}
fn r_frame(cur: &mut Cur<'_>) -> Result<PortableFrame, SnapshotError> {
    let func_id = cur.u32()?;
    let invocation = cur.u64()?;
    let span_file = cur.u32()?;
    let span_start = cur.u32()?;
    let span_end = cur.u32()?;
    let block = cur.u32()?;
    let stmt_idx = cur.u32()?;
    let dst = r_opt_place(cur)?;
    let ret_block = cur.u32()?;
    let is_boundary = cur.bool()?;
    let lcount = cur.count(MAX_SNAPSHOT_ITEMS, 1)?;
    let mut locals = Vec::with_capacity(lcount.min(256));
    for _ in 0..lcount {
        locals.push(if cur.bool()? { Some(r_val(cur, 0)?) } else { None });
    }
    Ok(PortableFrame {
        func_id,
        invocation,
        span_file,
        span_start,
        span_end,
        locals,
        block,
        stmt_idx,
        dst,
        ret_block,
        is_boundary,
    })
}
fn r_cref(cur: &mut Cur<'_>) -> Result<PortableCompactRef, SnapshotError> {
    Ok(match cur.u8()? {
        0 => PortableCompactRef::Local {
            frame: cur.u16()?,
            local: cur.u16()?,
        },
        1 => PortableCompactRef::Heap(cur.u64()?),
        2 => PortableCompactRef::Temp(cur.u64()?),
        3 => PortableCompactRef::Full(r_ref(cur, 0)?),
        other => {
            return Err(SnapshotError::InvalidData(format!(
                "unknown compact ref tag {other}"
            )));
        }
    })
}
fn r_sched(cur: &mut Cur<'_>) -> Result<PortableScheduler, SnapshotError> {
    let root_task = cur.u32()?;
    let active_task = cur.u32()?;
    let tcount = cur.count(MAX_SNAPSHOT_ITEMS, 24)?;
    let mut tasks = BTreeMap::new();
    for _ in 0..tcount {
        let key = cur.u32()?;
        let task_id = cur.u32()?;
        if key != task_id {
            return Err(SnapshotError::InvalidData(
                "task map key != task_id".to_owned(),
            ));
        }
        let parent = r_opt_u32(cur)?;
        let scope_id = r_opt_u64(cur)?;
        let base_depth = cur.u32()?;
        let top_depth = cur.u32()?;
        let flags = cur.u8()?;
        if (flags & !0b1111) != 0 {
            return Err(SnapshotError::InvalidData(format!(
                "invalid task flags 0x{flags:02x}"
            )));
        }
        let wait_kind = cur.u8()?;
        let saved_frames = if cur.bool()? {
            let frame_count = cur.u16()?;
            let bytes = cur.bytes(MAX_SNAPSHOT_BYTES)?;
            let cold = if cur.bool()? {
                let vn = cur.count(MAX_SNAPSHOT_ITEMS, 1)?;
                let mut values = Vec::with_capacity(vn.min(256));
                for _ in 0..vn {
                    values.push(r_val(cur, 0)?);
                }
                let pn = cur.count(MAX_SNAPSHOT_ITEMS, 8)?;
                let mut places = Vec::with_capacity(pn.min(256));
                for _ in 0..pn {
                    places.push(r_place(cur)?);
                }
                Some(PortableCompactCold { values, places })
            } else {
                None
            };
            Some(PortableCompactFrame {
                frame_count,
                bytes,
                cold,
            })
        } else {
            None
        };
        let wait = if cur.bool()? {
            let kind = cur.u8()?;
            let target = cur.u64()?;
            let deadline_ns = cur.u64()?;
            let dst = r_opt_u32(cur)?;
            let dst_spill = r_opt_place(cur)?;
            let next = cur.u32()?;
            let span_file = cur.u32()?;
            let span_start = cur.u32()?;
            let span_end = cur.u32()?;
            let payload = match cur.u8()? {
                0 => PortableWaitPayload::ChanRecv {
                    out_ref: r_cref(cur)?,
                },
                1 => PortableWaitPayload::ChanSend {
                    rej_ref: r_cref(cur)?,
                },
                2 => PortableWaitPayload::LockAcquire,
                3 => PortableWaitPayload::LockWith {
                    callback: cur.u32()?,
                    extra: cur.u64()?,
                },
                4 => {
                    let cap = cur.string()?;
                    let method = cur.string()?;
                    let call_method = cur.string()?;
                    let an = cur.count(MAX_SNAPSHOT_ITEMS, 1)?;
                    let mut call_args = Vec::with_capacity(an.min(64));
                    for _ in 0..an {
                        call_args.push(r_val(cur, 0)?);
                    }
                    let slice_target = if cur.bool()? {
                        Some((r_cref(cur)?, cur.u64()?, cur.u64()?))
                    } else {
                        None
                    };
                    PortableWaitPayload::Socket(PortableSocketArgs {
                        cap,
                        method,
                        call_method,
                        call_args,
                        slice_target,
                    })
                }
                5 => PortableWaitPayload::NetWait(PortableNetWaitArgs {
                    listener: cur.u64()?,
                    streams: r_u64_vec(cur)?,
                    chan: cur.u64()?,
                    chan_open: cur.bool()?,
                    out_stream: r_cref(cur)?,
                    out_ready: r_cref(cur)?,
                    out_msg: r_cref(cur)?,
                }),
                6 => PortableWaitPayload::Slot(PortableSlotArgs {
                    task_fn: cur.u32()?,
                    on_cancel: r_opt_u32(cur)?,
                    discard: r_opt_u32(cur)?,
                    context: cur.u64()?,
                }),
                7 => PortableWaitPayload::Join,
                8 => {
                    let count = cur.u32()? as usize;
                    if count > cur.data.len().saturating_sub(cur.pos) / 8 {
                        return Err(SnapshotError::InvalidData("truncated select channels".into()));
                    }
                    let mut chans = Vec::with_capacity(count);
                    for _ in 0..count {
                        chans.push(cur.u64()?);
                    }
                    PortableWaitPayload::Select(chans)
                }
                other => {
                    return Err(SnapshotError::InvalidData(format!(
                        "unknown wait payload tag {other}"
                    )));
                }
            };
            Some(PortableWaitState {
                kind,
                target,
                deadline_ns,
                dst,
                dst_spill,
                next,
                span_file,
                span_start,
                span_end,
                payload,
            })
        } else {
            None
        };
        let committed = if cur.bool()? {
            Some(match cur.u8()? {
                0 => PortableWaitOutcome::RecvItem(r_val(cur, 0)?),
                1 => PortableWaitOutcome::RecvClosed,
                2 => PortableWaitOutcome::RecvTimedOut,
                3 => PortableWaitOutcome::RecvCancelled,
                4 => PortableWaitOutcome::SendOk,
                5 => PortableWaitOutcome::SendClosed(r_val(cur, 0)?),
                6 => PortableWaitOutcome::SendTimedOut(r_val(cur, 0)?),
                7 => PortableWaitOutcome::SendCancelled(r_val(cur, 0)?),
                8 => PortableWaitOutcome::LockGranted,
                9 => PortableWaitOutcome::ScopeJoined(cur.u32()? as i32),
                10 => PortableWaitOutcome::SlotAdmitted(cur.u64()?),
                11 => PortableWaitOutcome::SocketDoneOk(r_val(cur, 0)?),
                12 => PortableWaitOutcome::SocketDoneTrap(cur.u32()?),
                13 => PortableWaitOutcome::NetWaitDone(cur.u32()?),
                14 => PortableWaitOutcome::TimerFired,
                15 => PortableWaitOutcome::ChanSelectReady(cur.u32()? as i32),
                other => {
                    return Err(SnapshotError::InvalidData(format!(
                        "unknown wait outcome tag {other}"
                    )));
                }
            })
        } else {
            None
        };
        let pending_start = if cur.bool()? {
            Some(PortablePendingStart {
                func_id: cur.u32()?,
                context: cur.u64()?,
                on_cancel: r_opt_u32(cur)?,
                discard: r_opt_u32(cur)?,
            })
        } else {
            None
        };
        let lock_guards = if cur.bool()? {
            let gn = cur.count(MAX_SNAPSHOT_ITEMS, 24)?;
            let mut gs = Vec::with_capacity(gn.min(64));
            for _ in 0..gn {
                gs.push(PortableLockGuard {
                    lock_id: cur.u64()?,
                    heap_id: cur.u64()?,
                    frame_depth: cur.u32()?,
                    caller_dst_local: r_opt_u32(cur)?,
                    caller_dst_spill: r_opt_place(cur)?,
                    caller_next: cur.u32()?,
                    span_file: cur.u32()?,
                    span_start: cur.u32()?,
                    span_end: cur.u32()?,
                });
            }
            Some(gs)
        } else {
            None
        };
        let pending_trap = r_opt_u32(cur)?.map(|x| x as i32);
        let polled_at_gen = cur.u64()?;
        tasks.insert(
            key,
            PortableTask {
                task_id,
                parent,
                scope_id,
                base_depth,
                top_depth,
                started: (flags & 1) != 0,
                terminal: (flags & 2) != 0,
                cancelled: (flags & 4) != 0,
                is_slot_priority: (flags & 8) != 0,
                wait_kind,
                saved_frames,
                wait,
                committed,
                pending_start,
                lock_guards,
                pending_trap,
                polled_at_gen,
            },
        );
    }
    let scount = cur.count(MAX_SNAPSHOT_ITEMS, 32)?;
    let mut scopes = BTreeMap::new();
    for _ in 0..scount {
        let sid = cur.u64()?;
        let owner_task = cur.u32()?;
        let limit = r_opt_u64(cur)?;
        let running_limit = r_opt_u64(cur)?;
        let live = cur.u64()?;
        let admitted = cur.u64()?;
        let cancelled = cur.bool()?;
        let trn = cur.count(MAX_SNAPSHOT_ITEMS, 8)?;
        let mut traps = BTreeMap::new();
        for _ in 0..trn {
            traps.insert(cur.u32()?, cur.u32()? as i32);
        }
        let child_tasks = r_u32_vec(cur)?;
        let pending_admission = r_u32_vec(cur)?;
        let join_waiters = r_u32_vec(cur)?;
        let cln = cur.count(MAX_SNAPSHOT_ITEMS, 16)?;
        let mut cleanups = Vec::with_capacity(cln.min(64));
        for _ in 0..cln {
            cleanups.push((cur.u32()?, cur.u32()?, cur.u64()?));
        }
        let cleanups_run = cur.bool()?;
        scopes.insert(
            sid,
            PortableSchedScope {
                owner_task,
                limit,
                running_limit,
                live,
                admitted,
                cancelled,
                traps,
                child_tasks,
                pending_admission,
                join_waiters,
                cleanups,
                cleanups_run,
            },
        );
    }
    let ready = r_u32_vec(cur)?;
    let priority_ready = r_u32_vec(cur)?;
    let tm_n = cur.count(MAX_SNAPSHOT_ITEMS, 13)?;
    let mut timers = Vec::with_capacity(tm_n.min(1024));
    for _ in 0..tm_n {
        timers.push((cur.u64()?, cur.u32()?, cur.u8()?));
    }
    let net_waiters = r_u32_vec(cur)?;
    let cn_n = cur.count(MAX_SNAPSHOT_ITEMS, 12)?;
    let mut chan_net_waiters = BTreeMap::new();
    for _ in 0..cn_n {
        let cid = cur.u64()?;
        chan_net_waiters.insert(cid, r_u32_vec(cur)?);
    }
    let net_progress_gen = cur.u64()?;
    let quantum_yielded = r_u32_vec(cur)?;
    let virtual_now_ns = cur.u64()?;
    let yield_quantum = cur.u64()?;
    let next_inline_scope = cur.u64()?;
    let resume_active = cur.bool()?;
    let quantum_end = cur.u64()?;
    Ok(PortableScheduler {
        root_task,
        active_task,
        tasks,
        scopes,
        ready,
        priority_ready,
        timers,
        net_waiters,
        chan_net_waiters,
        net_progress_gen,
        quantum_yielded,
        virtual_now_ns,
        yield_quantum,
        next_inline_scope,
        resume_active,
        quantum_end,
    })
}

fn r_effect_kind(cur: &mut Cur<'_>) -> Result<ExternalEffectKind, SnapshotError> {
    Ok(match cur.u8()? {
        0 => ExternalEffectKind::File {
            path_key: cur.string()?,
            mode: FileOpenMode::from_u8(cur.u8()?)
                .ok_or_else(|| SnapshotError::InvalidData("invalid file mode".to_owned()))?,
            cursor: cur.u64()?,
            content_sha256: r_opt_sha(cur)?,
        },
        1 => ExternalEffectKind::TcpListen {
            bind_addr: cur.string()?,
            backlog: cur.u32()?,
        },
        2 => ExternalEffectKind::TcpStream {
            peer_key: cur.string()?,
            local_key: if cur.bool()? { Some(cur.string()?) } else { None },
            protocol: cur.string()?,
            tls_sni: if cur.bool()? { Some(cur.string()?) } else { None },
            pending_read_len: cur.u32()?,
        },
        3 => ExternalEffectKind::HttpRequest {
            method: cur.string()?,
            target: cur.string()?,
            request_id: cur.u64()?,
            headers_sha256: cur.arr32()?,
        },
        4 => ExternalEffectKind::DatabaseConn {
            dsn_key: cur.string()?,
            tx_epoch: cur.u64()?,
            read_only: cur.bool()?,
        },
        5 => ExternalEffectKind::TimerSource {
            virtual_epoch_ns: cur.u64()?,
            interval_ns: r_opt_u64(cur)?,
        },
        6 => ExternalEffectKind::RandomStream {
            seed: cur.u64()?,
            consumed_bytes: cur.u64()?,
        },
        7 => ExternalEffectKind::Custom {
            capability: cur.string()?,
            operation: cur.string()?,
            args_payload: cur.bytes(MAX_SNAPSHOT_BYTES)?,
        },
        other => {
            return Err(SnapshotError::InvalidData(format!(
                "unknown effect kind tag {other}"
            )));
        }
    })
}
