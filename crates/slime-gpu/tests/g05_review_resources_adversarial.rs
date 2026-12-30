//! Independent blind adversarial tests for G05 (`slime_gpu::GpuResourceTracker`
//! and `slime_gpu::GpuBindingExclusivity`).

#![allow(clippy::unwrap_used)]

use slime_gpu::{
    BufferDesc, BufferUsage, ByteSpan, DeviceEpoch, FenceToken, GpuAccessMode,
    GpuBindingExclusivity, GpuDispatchSpec, GpuErrorKind, GpuHazardKind, GpuResourceBinding,
    GpuResourceTarget, GpuResourceTracker, HostMapAccess, MemoryKind, QueueId, SubmissionBinding,
    SubmissionHandle, SubresourceSpan, TransferKind,
};

fn storage_desc(label: &str, byte_size: u64) -> BufferDesc {
    BufferDesc {
        label: label.to_owned(),
        byte_size,
        usage: BufferUsage::STORAGE
            .union(BufferUsage::COPY_SRC)
            .union(BufferUsage::COPY_DST)
            .union(BufferUsage::HOST_WRITE),
        memory: MemoryKind::DeviceLocal,
    }
}

fn shared_desc(label: &str, byte_size: u64) -> BufferDesc {
    BufferDesc {
        label: label.to_owned(),
        byte_size,
        usage: BufferUsage::STORAGE
            .union(BufferUsage::COPY_SRC)
            .union(BufferUsage::COPY_DST)
            .union(BufferUsage::MAP_READ)
            .union(BufferUsage::MAP_WRITE)
            .union(BufferUsage::HOST_WRITE),
        memory: MemoryKind::Shared,
    }
}

fn staging_upload_desc(label: &str, byte_size: u64) -> BufferDesc {
    BufferDesc {
        label: label.to_owned(),
        byte_size,
        usage: BufferUsage::COPY_SRC
            .union(BufferUsage::MAP_WRITE)
            .union(BufferUsage::HOST_WRITE),
        memory: MemoryKind::StagingUpload,
    }
}

fn staging_readback_desc(label: &str, byte_size: u64) -> BufferDesc {
    BufferDesc {
        label: label.to_owned(),
        byte_size,
        usage: BufferUsage::COPY_DST.union(BufferUsage::MAP_READ),
        memory: MemoryKind::StagingReadback,
    }
}

fn whole_rw(buffer: slime_gpu::DeviceBufferHandle, binding: u32) -> SubmissionBinding {
    SubmissionBinding {
        buffer,
        span: SubresourceSpan::Whole,
        group: 0,
        binding,
        access: GpuAccessMode::ReadWrite,
    }
}

fn whole_r(buffer: slime_gpu::DeviceBufferHandle, binding: u32) -> SubmissionBinding {
    SubmissionBinding {
        buffer,
        span: SubresourceSpan::Whole,
        group: 0,
        binding,
        access: GpuAccessMode::Read,
    }
}

#[test]
fn control_in_flight_mutation_chain_and_disjoint_spans() {
    let q0 = QueueId(0);
    let q1 = QueueId(1);
    let mut t = GpuResourceTracker::new(4096);
    let b = t.allocate_buffer(storage_desc("buf", 256)).unwrap();

    // Disjoint byte spans [0..64] and [64..128] run concurrently on two queues.
    let e0 = t.begin_encoder(q0).unwrap();
    t.encode_dispatch(
        e0,
        "w0",
        &[SubmissionBinding {
            buffer: b,
            span: SubresourceSpan::Bytes(ByteSpan::new(0, 64)),
            group: 0,
            binding: 0,
            access: GpuAccessMode::ReadWrite,
        }],
    )
    .unwrap();
    let s0 = t.submit(e0, &[]).unwrap().submission;

    let e1 = t.begin_encoder(q1).unwrap();
    t.encode_dispatch(
        e1,
        "w1",
        &[SubmissionBinding {
            buffer: b,
            span: SubresourceSpan::Bytes(ByteSpan::new(64, 64)),
            group: 0,
            binding: 0,
            access: GpuAccessMode::ReadWrite,
        }],
    )
    .unwrap();
    let s1 = t.submit(e1, &[]).unwrap().submission;

    // 1-byte overlap [63..65] is blocked by both fences; host_write to [128..192] is legal.
    assert_eq!(
        t.host_write(b, ByteSpan::new(63, 2)).unwrap_err().kind,
        GpuErrorKind::InFlightHazard
    );
    assert!(t.host_write(b, ByteSpan::new(128, 64)).is_ok());

    // Chain s2 on q0 reading [0..64] (read-only WAR still blocks CPU write).
    let e2 = t.begin_encoder(q0).unwrap();
    t.encode_dispatch(
        e2,
        "r0",
        &[SubmissionBinding {
            buffer: b,
            span: SubresourceSpan::Bytes(ByteSpan::new(0, 64)),
            group: 0,
            binding: 0,
            access: GpuAccessMode::Read,
        }],
    )
    .unwrap();
    let s2 = t.submit(e2, &[]).unwrap().submission;

    // Completing s0 alone must NOT allow CPU write to [0..64] while s2 still reads it.
    t.complete_fence(q0, s0.fence.value).unwrap();
    assert_eq!(
        t.host_write(b, ByteSpan::new(0, 64)).unwrap_err().kind,
        GpuErrorKind::InFlightHazard
    );
    let readiness = t.legal_cpu_mutation_point(b, ByteSpan::new(0, 64)).unwrap();
    assert!(!readiness.is_legal_now());
    assert_eq!(readiness.blocking_fences, vec![s2.fence]);

    // Completing s2 unlocks [0..64] while [64..128] remains blocked by s1.
    t.complete_fence(q0, s2.fence.value).unwrap();
    assert!(t.host_write(b, ByteSpan::new(0, 64)).is_ok());
    assert_eq!(
        t.host_write(b, ByteSpan::new(64, 64)).unwrap_err().kind,
        GpuErrorKind::InFlightHazard
    );
    t.complete_fence(q1, s1.fence.value).unwrap();
    assert!(t.host_write(b, ByteSpan::whole(256)).is_ok());
}

#[test]
fn control_deferred_release_fanout_and_aba_and_epoch_isolation() {
    let mut t = GpuResourceTracker::new(1024);
    let b = t.allocate_buffer(shared_desc("shared", 128)).unwrap();

    // 4 queues x 4 dispatches = 16 readers + 1 read map.
    let mut subs = Vec::new();
    for qi in 0..4u32 {
        for _ in 0..4 {
            let e = t.begin_encoder(QueueId(qi)).unwrap();
            t.encode_dispatch(e, "reader", &[whole_r(b, 0)]).unwrap();
            subs.push(t.submit(e, &[]).unwrap().submission);
        }
    }
    let map = t
        .map_buffer(b, ByteSpan::whole(128), HostMapAccess::Read)
        .unwrap();

    // Release immediately invalidates caller handle, but retains bytes until last consumer.
    assert!(!t.release_buffer(b).unwrap());
    assert_eq!(t.release_buffer(b).unwrap_err().kind, GpuErrorKind::StaleHandle);
    assert_eq!(t.stats().pending_release_bytes, 128);
    assert_eq!(t.stats().active_bytes, 0);

    // Complete out-of-order: queues 3, 2, 1, then queue 0, then unmap.
    for qi in (0..4u32).rev() {
        let rep = t.complete_fence(QueueId(qi), 4).unwrap();
        assert!(rep.freed_buffers.is_empty());
        assert_eq!(t.stats().pending_release_bytes, 128);
    }
    let freed = t.unmap_buffer(map).unwrap();
    assert_eq!(freed, Some(b));
    assert_eq!(t.stats().pending_release_bytes, 0);
    assert_eq!(t.stats().active_bytes, 0);

    // Slot reuse bumps generation; stale handle b must fail and never touch b2.
    let b2 = t.allocate_buffer(shared_desc("tenant2", 128)).unwrap();
    assert_eq!(b2.id, b.id);
    assert!(b2.generation > b.generation);
    assert_eq!(t.release_buffer(b).unwrap_err().kind, GpuErrorKind::StaleHandle);
    assert_eq!(
        t.host_write(b, ByteSpan::whole(128)).unwrap_err().kind,
        GpuErrorKind::StaleHandle
    );
    assert!(t.host_write(b2, ByteSpan::whole(128)).is_ok());

    // Device loss & recovery: old epoch handle fails even when new epoch allocates slot 0.
    let e = t.begin_encoder(QueueId(0)).unwrap();
    t.encode_dispatch(e, "pre_loss", &[whole_rw(b2, 0)]).unwrap();
    let pre_sub = t.submit(e, &[]).unwrap().submission;
    t.mark_device_lost("hang");
    assert_eq!(
        t.complete_fence_token(pre_sub.fence).unwrap_err().kind,
        GpuErrorKind::DeviceLost
    );
    let rec = t.recover_device().unwrap();
    assert_eq!(rec.new_epoch, DeviceEpoch(2));
    assert_eq!(
        t.complete_fence_token(pre_sub.fence).unwrap_err().kind,
        GpuErrorKind::AbandonedGeneration
    );
    let b3 = t.allocate_buffer(shared_desc("post_loss", 128)).unwrap();
    assert_eq!(b3.id, b2.id);
    assert_eq!(b3.epoch, DeviceEpoch(2));
    assert_eq!(t.release_buffer(b2).unwrap_err().kind, GpuErrorKind::DeviceLost);
    assert!(t.host_write(b3, ByteSpan::whole(128)).is_ok());
}

#[test]
fn control_staging_roundtrip_and_overflow_rejection() {
    let q0 = QueueId(0);
    let mut t = GpuResourceTracker::new(1024);
    let up = t.allocate_buffer(staging_upload_desc("up", 64)).unwrap();
    let dev = t.allocate_buffer(storage_desc("dev", 64)).unwrap();
    let down = t
        .allocate_buffer(staging_readback_desc("down", 64))
        .unwrap();

    // Overflowing spans fail validation without wraparound.
    assert_eq!(
        t.host_write(up, ByteSpan::new(u64::MAX - 4, 8))
            .unwrap_err()
            .kind,
        GpuErrorKind::Validation
    );

    let wm = t
        .map_buffer(up, ByteSpan::whole(64), HostMapAccess::Write)
        .unwrap();
    t.write_mapped(wm, 0, 64).unwrap();
    assert_eq!(
        t.write_mapped(wm, u64::MAX - 2, 4).unwrap_err().kind,
        GpuErrorKind::Validation
    );
    // Double map and unmapped-needed dispatch both fail.
    assert_eq!(
        t.map_buffer(up, ByteSpan::new(63, 1), HostMapAccess::Read)
            .unwrap_err()
            .kind,
        GpuErrorKind::Validation
    );
    let enc = t.begin_encoder(q0).unwrap();
    assert_eq!(
        t.encode_copy(enc, up, ByteSpan::whole(64), dev, ByteSpan::whole(64))
            .unwrap_err()
            .kind,
        GpuErrorKind::HostMapConflict
    );
    t.unmap_buffer(wm).unwrap();
    assert_eq!(
        t.unmap_buffer(wm).unwrap_err().kind,
        GpuErrorKind::StaleHandle
    );

    assert_eq!(
        t.encode_copy(enc, up, ByteSpan::whole(64), dev, ByteSpan::whole(64))
            .unwrap(),
        TransferKind::Upload
    );
    t.encode_dispatch(enc, "kernel", &[whole_rw(dev, 0)]).unwrap();
    assert_eq!(
        t.encode_copy(enc, dev, ByteSpan::whole(64), down, ByteSpan::whole(64))
            .unwrap(),
        TransferKind::Readback
    );
    let sub = t.submit(enc, &[]).unwrap().submission;

    // Staging reuse and readback before DMA fence completion must fail.
    assert_eq!(
        t.host_write(up, ByteSpan::whole(64)).unwrap_err().kind,
        GpuErrorKind::InFlightHazard
    );
    assert_eq!(
        t.map_buffer(down, ByteSpan::whole(64), HostMapAccess::Read)
            .unwrap_err()
            .kind,
        GpuErrorKind::InFlightHazard
    );
    t.complete_fence(q0, sub.fence.value).unwrap();
    let rm = t
        .map_buffer(down, ByteSpan::whole(64), HostMapAccess::Read)
        .unwrap();
    assert_eq!(
        t.write_mapped(rm, 0, 4).unwrap_err().kind,
        GpuErrorKind::HostMapConflict
    );
    t.unmap_buffer(rm).unwrap();
}

#[test]
fn adversarial_alternating_cancel_and_complete_bounds_abandoned_fences() {
    // Alternating complete (odd fence) and cancel (even fence) across 10,000 cycles
    // must keep metadata bounded rather than growing O(N) forever.
    let q0 = QueueId(0);
    let mut t = GpuResourceTracker::new(4096);
    for i in 0..5000u64 {
        let b = t.allocate_buffer(storage_desc("buf", 64)).unwrap();
        let e = t.begin_encoder(q0).unwrap();
        t.encode_dispatch(e, "k", &[whole_rw(b, 0)]).unwrap();
        let sub = t.submit(e, &[]).unwrap().submission;
        if i % 2 == 1 {
            t.cancel_submission(sub).unwrap();
        }
        t.release_buffer(b).unwrap();
        t.complete_fence(q0, sub.fence.value).unwrap();
    }
    let st = t.stats();
    assert_eq!(st.active_bytes + st.pending_release_bytes, 0);
    assert_eq!(st.slot_table_len, 1);
    assert!(
        st.abandoned_fence_intervals <= 64,
        "abandoned_fences grew unboundedly to {} intervals under alternating complete/cancel",
        st.abandoned_fence_intervals
    );
}

#[test]
fn adversarial_whole_write_then_partial_read_preserves_raw_hazard() {
    // Dispatch 1 writes whole buffer B; Dispatch 2 reads col 0 (or [0..64]);
    // Dispatch 3 reads col 1 (or [64..128]) and MUST still receive a RAW hazard.
    let q0 = QueueId(0);
    let mut t = GpuResourceTracker::new(1024);
    let b = t.allocate_buffer(storage_desc("b", 128)).unwrap();
    let e = t.begin_encoder(q0).unwrap();
    t.encode_dispatch(e, "w_all", &[whole_rw(b, 0)]).unwrap();
    let h2 = t
        .encode_dispatch(
            e,
            "r_col0",
            &[SubmissionBinding {
                buffer: b,
                span: SubresourceSpan::Column {
                    column_index: 0,
                    range: None,
                },
                group: 0,
                binding: 0,
                access: GpuAccessMode::Read,
            }],
        )
        .unwrap();
    assert!(h2.iter().any(|h| h.kind == GpuHazardKind::ReadAfterWrite));
    let h3 = t
        .encode_dispatch(
            e,
            "r_col1",
            &[SubmissionBinding {
                buffer: b,
                span: SubresourceSpan::Column {
                    column_index: 1,
                    range: None,
                },
                group: 0,
                binding: 0,
                access: GpuAccessMode::Read,
            }],
        )
        .unwrap();
    assert!(
        h3.iter().any(|h| h.kind == GpuHazardKind::ReadAfterWrite),
        "partial barrier on col 0 erased RAW hazard for whole buffer's col 1"
    );
}

#[test]
fn adversarial_whole_write_then_byterange_read_preserves_raw_hazard() {
    let mut ex = GpuBindingExclusivity::new();
    ex.record_dispatch(&GpuDispatchSpec {
        name: "w_all".into(),
        bindings: vec![GpuResourceBinding {
            resource: GpuResourceTarget::ByteRange {
                buffer_id: 1,
                offset: 0,
                len: 128,
            },
            group: 0,
            binding: 0,
            access: GpuAccessMode::ReadWrite,
        }],
    })
    .unwrap();
    let p2 = ex
        .record_dispatch(&GpuDispatchSpec {
            name: "r_lo".into(),
            bindings: vec![GpuResourceBinding {
                resource: GpuResourceTarget::ByteRange {
                    buffer_id: 1,
                    offset: 0,
                    len: 64,
                },
                group: 0,
                binding: 0,
                access: GpuAccessMode::Read,
            }],
        })
        .unwrap();
    assert!(p2
        .hazards
        .iter()
        .any(|h| h.kind == GpuHazardKind::ReadAfterWrite));
    let p3 = ex
        .record_dispatch(&GpuDispatchSpec {
            name: "r_hi".into(),
            bindings: vec![GpuResourceBinding {
                resource: GpuResourceTarget::ByteRange {
                    buffer_id: 1,
                    offset: 64,
                    len: 64,
                },
                group: 0,
                binding: 0,
                access: GpuAccessMode::Read,
            }],
        })
        .unwrap();
    assert!(
        p3.hazards
            .iter()
            .any(|h| h.kind == GpuHazardKind::ReadAfterWrite),
        "partial barrier on [0..64] erased RAW hazard for [64..128]"
    );
}

#[test]
fn adversarial_pending_readback_blocks_host_write_until_consumed() {
    let q0 = QueueId(0);
    let mut t = GpuResourceTracker::new(1024);
    let b = t.allocate_buffer(shared_desc("b", 64)).unwrap();
    let e = t.begin_encoder(q0).unwrap();
    t.encode_dispatch(e, "writer", &[whole_rw(b, 0)]).unwrap();
    let sub = t.submit(e, &[]).unwrap().submission;
    let rb = t.begin_readback(sub, b, ByteSpan::whole(64)).unwrap();
    t.complete_fence(q0, sub.fence.value).unwrap();

    // While rb is unconsumed, CPU mutation would clobber the readback bytes before finish_readback.
    let res = t.host_write(b, ByteSpan::whole(64));
    assert!(
        res.is_err(),
        "host_write succeeded while unconsumed ReadbackHandle {rb:?} was still pending"
    );
}

#[test]
fn adversarial_forged_zero_fence_rejected_in_begin_readback() {
    let q0 = QueueId(0);
    let mut t = GpuResourceTracker::new(1024);
    let b = t.allocate_buffer(shared_desc("b", 64)).unwrap();
    let fake_zero = SubmissionHandle {
        id: 999_999,
        fence: FenceToken {
            queue: q0,
            value: 0,
            epoch: t.epoch(),
        },
    };
    assert!(
        t.begin_readback(fake_zero, b, ByteSpan::whole(64)).is_err(),
        "begin_readback accepted unsubmitted fence value 0 with forged submission id"
    );
}

#[test]
fn adversarial_forged_submission_id_rejected_in_begin_readback() {
    let q0 = QueueId(0);
    let mut t = GpuResourceTracker::new(1024);
    let b = t.allocate_buffer(shared_desc("b", 64)).unwrap();
    let e = t.begin_encoder(q0).unwrap();
    t.encode_dispatch(e, "w", &[whole_rw(b, 0)]).unwrap();
    let sub = t.submit(e, &[]).unwrap().submission;
    let forged_id = SubmissionHandle {
        id: sub.id + 100,
        fence: sub.fence,
    };
    assert!(
        t.begin_readback(forged_id, b, ByteSpan::whole(64)).is_err(),
        "begin_readback accepted forged submission.id for live fence"
    );
}

#[test]
fn adversarial_tampered_readback_rejected_in_cancel_readback() {
    let q0 = QueueId(0);
    let mut t = GpuResourceTracker::new(1024);
    let b = t.allocate_buffer(shared_desc("b", 64)).unwrap();
    let e = t.begin_encoder(q0).unwrap();
    t.encode_dispatch(e, "w", &[whole_rw(b, 0)]).unwrap();
    let sub = t.submit(e, &[]).unwrap().submission;
    let rb = t.begin_readback(sub, b, ByteSpan::whole(64)).unwrap();
    let mut tampered = rb;
    tampered.buffer.epoch = DeviceEpoch(999);
    tampered.buffer.generation = 999;
    tampered.submission.id = 999;
    assert!(
        t.cancel_readback(tampered).is_err(),
        "cancel_readback accepted tampered epoch/generation/submission metadata"
    );
}

#[test]
fn adversarial_tampered_readback_span_rejected_in_finish_readback() {
    let q0 = QueueId(0);
    let mut t = GpuResourceTracker::new(1024);
    let b = t.allocate_buffer(shared_desc("b", 128)).unwrap();
    let e = t.begin_encoder(q0).unwrap();
    t.encode_dispatch(e, "w", &[whole_rw(b, 0)]).unwrap();
    let sub = t.submit(e, &[]).unwrap().submission;
    let mut rb = t.begin_readback(sub, b, ByteSpan::new(0, 32)).unwrap();
    t.complete_fence(q0, sub.fence.value).unwrap();
    rb.span = ByteSpan::new(0, 128);
    assert!(
        t.finish_readback(rb).is_err(),
        "finish_readback accepted tampered span [0..128] on readback registered for [0..32]"
    );
}

#[test]
fn adversarial_same_queue_consumer_after_cancelled_producer_invalidated() {
    let q0 = QueueId(0);
    let mut t = GpuResourceTracker::new(1024);
    let b = t.allocate_buffer(shared_desc("b", 64)).unwrap();
    let e1 = t.begin_encoder(q0).unwrap();
    t.encode_dispatch(e1, "producer", &[whole_rw(b, 0)]).unwrap();
    let s1 = t.submit(e1, &[]).unwrap().submission;
    let e2 = t.begin_encoder(q0).unwrap();
    t.encode_dispatch(e2, "consumer", &[whole_r(b, 0)]).unwrap();
    let s2 = t.submit(e2, &[]).unwrap().submission;
    let rb2 = t.begin_readback(s2, b, ByteSpan::whole(64)).unwrap();
    t.cancel_submission(s1).unwrap();
    t.complete_fence(q0, s2.fence.value).unwrap();
    assert!(
        t.finish_readback(rb2).is_err(),
        "readback from consumer s2 succeeded even though FIFO producer s1 was cancelled"
    );
}
