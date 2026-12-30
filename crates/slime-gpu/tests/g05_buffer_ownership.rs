//! Comprehensive lifecycle tests for `slime_gpu::GpuResourceTracker` covering:
//! - host writes/reads/maps before completion (`E_GPU_IN_FLIGHT`)
//! - overlapping writable bindings & self-overlapping copies (`E_GPU_BINDING_ALIAS`)
//! - disjoint byte spans & disjoint SoA columns running concurrently (single & multi-queue)
//! - cross-queue ordering via transitive fence tokens
//! - staging uploads/readbacks and exclusive/shared host maps (`E_GPU_HOST_MAP`)
//! - stale handles & generational slot reuse (`E_GPU_STALE_HANDLE`)
//! - cancellation & readbacks from abandoned generations (`E_GPU_ABANDONED_GENERATION`)
//! - device loss, recovery, and late callbacks (`E_GPU_DEVICE_LOST`)
//! - release after last real consumer (encoder, submission, host map, readback, retiring cancel)
//! - bounded device memory and bounded tracking state across 10,000 repeated cancel cycles
//! - byte-span overflow and budget exhaustion (`E_GPU_OOM`)

use slime_gpu::{
    BufferDesc, BufferUsage, ByteSpan, GpuAccessMode, GpuBindingExclusivity, GpuDispatchSpec,
    GpuErrorKind, GpuHazardKind, GpuResourceBinding, GpuResourceTarget, GpuResourceTracker,
    HostMapAccess, MemoryKind, QueueId, SubmissionBinding, SubresourceSpan, TransferKind,
};

fn storage_rw_desc(label: &str, byte_size: u64) -> BufferDesc {
    BufferDesc {
        label: label.into(),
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
        label: label.into(),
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
        label: label.into(),
        byte_size,
        usage: BufferUsage::COPY_SRC
            .union(BufferUsage::MAP_WRITE)
            .union(BufferUsage::HOST_WRITE),
        memory: MemoryKind::StagingUpload,
    }
}

fn staging_readback_desc(label: &str, byte_size: u64) -> BufferDesc {
    BufferDesc {
        label: label.into(),
        byte_size,
        usage: BufferUsage::COPY_DST.union(BufferUsage::MAP_READ),
        memory: MemoryKind::StagingReadback,
    }
}

#[test]
fn host_write_and_read_before_completion_fail_until_exact_fence() {
    let mut tr = GpuResourceTracker::new(1024 * 1024);
    let q0 = QueueId(0);
    let buf = tr.allocate_buffer(shared_desc("state", 256)).expect("alloc");

    // Host mutation legal immediately while idle.
    assert!(tr
        .legal_cpu_mutation_point(buf, ByteSpan::new(0, 128))
        .expect("readiness")
        .is_legal_now());
    tr.host_write(buf, ByteSpan::new(0, 128)).expect("idle write");

    // Submit write to [0, 128) on q0.
    let enc = tr.begin_encoder(q0).expect("enc");
    tr.encode_dispatch(
        enc,
        "step",
        &[SubmissionBinding {
            buffer: buf,
            span: SubresourceSpan::Bytes(ByteSpan::new(0, 128)),
            group: 0,
            binding: 0,
            access: GpuAccessMode::ReadWrite,
        }],
    )
    .expect("encode");
    let sub = tr.submit(enc, &[]).expect("submit").submission;

    // Exact mutation point names sub.fence.
    let ready = tr
        .legal_cpu_mutation_point(buf, ByteSpan::new(64, 64))
        .expect("readiness");
    assert!(!ready.is_legal_now());
    assert_eq!(ready.blocking_fences, vec![sub.fence]);

    // Overlapping host write & read fail with E_GPU_IN_FLIGHT.
    let err_w = tr.host_write(buf, ByteSpan::new(0, 64)).expect_err("write must fail");
    assert_eq!(err_w.kind, GpuErrorKind::InFlightHazard);
    assert_eq!(err_w.code(), Some("E_GPU_IN_FLIGHT"));
    let err_r = tr.host_read(buf, ByteSpan::new(64, 64)).expect_err("read must fail");
    assert_eq!(err_r.kind, GpuErrorKind::InFlightHazard);

    // Disjoint span [128, 256) is legal concurrently right now!
    assert!(tr
        .legal_cpu_mutation_point(buf, ByteSpan::new(128, 128))
        .expect("disjoint readiness")
        .is_legal_now());
    tr.host_write(buf, ByteSpan::new(128, 128))
        .expect("disjoint write legal");
    tr.host_read(buf, ByteSpan::new(128, 128))
        .expect("disjoint read legal");

    // Completing fence unlocks [0, 128) for CPU mutation.
    let rep = tr.complete_fence(q0, sub.fence.value).expect("complete");
    assert_eq!(rep.retired_completed, vec![sub]);
    assert!(tr
        .legal_cpu_mutation_point(buf, ByteSpan::new(0, 128))
        .expect("readiness after fence")
        .is_legal_now());
    tr.host_write(buf, ByteSpan::new(0, 128)).expect("write after fence");
}

#[test]
fn overlapping_bindings_and_self_copy_fail_while_disjoint_spans_run_concurrently() {
    let mut tr = GpuResourceTracker::new(4096);
    let q0 = QueueId(0);
    let q1 = QueueId(1);
    let q2 = QueueId(2);
    let buf = tr.allocate_buffer(storage_rw_desc("atlas", 512)).expect("alloc");

    // Overlapping writable byte spans rejected.
    let enc_bad = tr.begin_encoder(q0).expect("enc");
    let alias = tr
        .encode_dispatch(
            enc_bad,
            "overlap",
            &[
                SubmissionBinding {
                    buffer: buf,
                    span: SubresourceSpan::Bytes(ByteSpan::new(0, 129)),
                    group: 0,
                    binding: 0,
                    access: GpuAccessMode::ReadWrite,
                },
                SubmissionBinding {
                    buffer: buf,
                    span: SubresourceSpan::Bytes(ByteSpan::new(128, 128)),
                    group: 0,
                    binding: 1,
                    access: GpuAccessMode::Read,
                },
            ],
        )
        .expect_err("overlap must fail");
    assert_eq!(alias.kind, GpuErrorKind::BindingAlias);
    assert_eq!(alias.code(), Some("E_GPU_BINDING_ALIAS"));

    // Self-overlapping copy rejected.
    let self_copy = tr
        .encode_copy(
            enc_bad,
            buf,
            ByteSpan::new(0, 64),
            buf,
            ByteSpan::new(32, 64),
        )
        .expect_err("self-overlap copy must fail");
    assert_eq!(self_copy.kind, GpuErrorKind::BindingAlias);
    tr.cancel_encoder(enc_bad).expect("cancel");

    // Disjoint byte spans on q0 and q1 run concurrently with NO wait fence!
    let e0 = tr.begin_encoder(q0).expect("e0");
    let h0 = tr
        .encode_dispatch(
            e0,
            "left",
            &[SubmissionBinding {
                buffer: buf,
                span: SubresourceSpan::Bytes(ByteSpan::new(0, 256)),
                group: 0,
                binding: 0,
                access: GpuAccessMode::ReadWrite,
            }],
        )
        .expect("left");
    assert!(h0.is_empty());
    let s0 = tr.submit(e0, &[]).expect("s0").submission;

    let e1 = tr.begin_encoder(q1).expect("e1");
    tr.encode_dispatch(
        e1,
        "right",
        &[SubmissionBinding {
            buffer: buf,
            span: SubresourceSpan::Bytes(ByteSpan::new(256, 256)),
            group: 0,
            binding: 0,
            access: GpuAccessMode::ReadWrite,
        }],
    )
    .expect("right");
    let s1 = tr.submit(e1, &[]).expect("s1 disjoint concurrent").submission;

    // Cross-queue overlapping read on q2 without waiting on s0 fails.
    let e2 = tr.begin_encoder(q2).expect("e2");
    tr.encode_dispatch(
        e2,
        "read_left",
        &[SubmissionBinding {
            buffer: buf,
            span: SubresourceSpan::Bytes(ByteSpan::new(0, 256)),
            group: 0,
            binding: 0,
            access: GpuAccessMode::Read,
        }],
    )
    .expect("encode read_left");
    let err_cq = tr.submit(e2, &[]).expect_err("unordered cross-queue RAW must fail");
    assert_eq!(err_cq.kind, GpuErrorKind::InFlightHazard);

    // Waiting on s0 allows q2 to read [0, 256), and transitive wait on s2 allows q1 to write it.
    let s2 = tr.submit(e2, &[s0.fence]).expect("ordered read").submission;
    let e3 = tr.begin_encoder(q1).expect("e3");
    tr.encode_dispatch(
        e3,
        "overwrite_left",
        &[SubmissionBinding {
            buffer: buf,
            span: SubresourceSpan::Bytes(ByteSpan::new(0, 256)),
            group: 0,
            binding: 0,
            access: GpuAccessMode::ReadWrite,
        }],
    )
    .expect("encode overwrite");
    let s3 = tr.submit(e3, &[s2.fence]).expect("transitive wait satisfies s0 too").submission;

    tr.complete_fence(q0, s0.fence.value).expect("done q0");
    tr.complete_fence(q2, s2.fence.value).expect("done q2");
    tr.complete_fence(q1, s3.fence.value).expect("done q1");
    assert!(s1.fence.value < s3.fence.value);
    assert_eq!(tr.stats().active_submissions, 0);

    // Also verify GpuBindingExclusivity ByteRange overlap & non-overlap.
    let mut ex = GpuBindingExclusivity::new();
    let r_a = GpuResourceTarget::ByteRange { buffer_id: 9, offset: 0, len: 64 };
    let r_b = GpuResourceTarget::ByteRange { buffer_id: 9, offset: 64, len: 64 };
    let r_ov = GpuResourceTarget::ByteRange { buffer_id: 9, offset: 63, len: 4 };
    let r_zero = GpuResourceTarget::ByteRange { buffer_id: 9, offset: 10, len: 0 };
    assert!(!r_a.overlaps(r_b));
    assert!(r_a.overlaps(r_ov));
    assert!(!r_a.overlaps(r_zero));
    let p = ex
        .record_dispatch(&GpuDispatchSpec {
            name: "disjoint_bytes".into(),
            bindings: vec![
                GpuResourceBinding { resource: r_a, group: 0, binding: 0, access: GpuAccessMode::ReadWrite },
                GpuResourceBinding { resource: r_b, group: 0, binding: 1, access: GpuAccessMode::ReadWrite },
            ],
        })
        .expect("disjoint bytes allowed");
    assert!(p.hazards.is_empty());
    let p2 = ex
        .record_dispatch(&GpuDispatchSpec {
            name: "raw_byte".into(),
            bindings: vec![GpuResourceBinding { resource: r_ov, group: 0, binding: 0, access: GpuAccessMode::Read }],
        })
        .expect("raw byte");
    assert_eq!(p2.hazards[0].kind, GpuHazardKind::ReadAfterWrite);
}

#[test]
fn staging_transfers_host_maps_and_release_after_last_consumer() {
    let mut tr = GpuResourceTracker::new(4096);
    let q = QueueId(0);
    let up = tr.allocate_buffer(staging_upload_desc("up", 256)).expect("up");
    let dev = tr.allocate_buffer(storage_rw_desc("dev", 256)).expect("dev");
    let down = tr.allocate_buffer(staging_readback_desc("down", 256)).expect("down");

    // Device-local buffers cannot be host-mapped or directly host-read.
    assert_eq!(
        tr.map_buffer(dev, ByteSpan::new(0, 64), HostMapAccess::Read)
            .expect_err("device-local map must fail")
            .kind,
        GpuErrorKind::HostMapConflict
    );
    assert_eq!(
        tr.host_read(dev, ByteSpan::new(0, 64))
            .expect_err("device-local host read must fail")
            .kind,
        GpuErrorKind::Validation
    );
    // StagingReadback rejects host_write without HOST_WRITE/MAP_WRITE.
    assert_eq!(
        tr.host_write(down, ByteSpan::new(0, 64))
            .expect_err("staging readback host_write must fail")
            .kind,
        GpuErrorKind::Validation
    );

    // Exclusive write map blocks overlapping map, direct host_write, and GPU upload.
    let m0 = tr
        .map_buffer(up, ByteSpan::new(0, 128), HostMapAccess::Write)
        .expect("map write");
    tr.write_mapped(m0, 0, 128).expect("valid mapped write");
    assert!(tr.write_mapped(m0, 120, 16).is_err());
    // Disjoint write map succeeds!
    let m1 = tr
        .map_buffer(up, ByteSpan::new(128, 128), HostMapAccess::Write)
        .expect("disjoint map write");
    assert_eq!(
        tr.map_buffer(up, ByteSpan::new(64, 64), HostMapAccess::Write)
            .expect_err("overlapping map must fail")
            .kind,
        GpuErrorKind::HostMapConflict
    );
    assert_eq!(
        tr.host_write(up, ByteSpan::new(0, 32))
            .expect_err("host_write while mapped must fail")
            .kind,
        GpuErrorKind::HostMapConflict
    );

    let enc = tr.begin_encoder(q).expect("enc");
    assert_eq!(
        tr.encode_copy(enc, up, ByteSpan::new(0, 128), dev, ByteSpan::new(0, 128))
            .expect_err("copy from mapped span must fail")
            .kind,
        GpuErrorKind::HostMapConflict
    );
    tr.unmap_buffer(m0).expect("unmap m0");
    assert_eq!(
        tr.unmap_buffer(m0).expect_err("double unmap must fail").kind,
        GpuErrorKind::StaleHandle
    );

    let kind_up = tr
        .encode_copy(enc, up, ByteSpan::new(0, 128), dev, ByteSpan::new(0, 128))
        .expect("upload copy");
    assert_eq!(kind_up, TransferKind::Upload);
    let kind_rb = tr
        .encode_copy(enc, dev, ByteSpan::new(0, 128), down, ByteSpan::new(0, 128))
        .expect("readback copy");
    assert_eq!(kind_rb, TransferKind::Readback);
    let sub = tr.submit(enc, &[]).expect("submit").submission;
    let rb = tr
        .begin_readback(sub, down, ByteSpan::new(0, 128))
        .expect("begin_readback");

    // Release caller handles while consumers are still active: bytes MUST stay retained!
    assert!(!tr.release_buffer(up).expect("release up deferred by sub + m1"));
    assert!(!tr.release_buffer(dev).expect("release dev deferred by sub"));
    assert!(!tr.release_buffer(down).expect("release down deferred by sub + rb"));
    assert_eq!(tr.stats().pending_release_buffers, 3);
    assert_eq!(tr.stats().pending_release_bytes, 768);

    // Released handle immediately fails for new ops.
    assert_eq!(
        tr.host_write(up, ByteSpan::new(128, 32))
            .expect_err("released handle stale")
            .kind,
        GpuErrorKind::StaleHandle
    );

    // Readback before completion fails!
    assert_eq!(
        tr.finish_readback(rb)
            .expect_err("readback before completion must fail")
            .kind,
        GpuErrorKind::InFlightHazard
    );

    // Completing fence frees `dev`, retains `up` (because m1 is still mapped) and `down` (because rb is live).
    let rep = tr.complete_fence(q, sub.fence.value).expect("complete");
    assert_eq!(rep.freed_buffers, vec![dev]);
    assert_eq!(tr.stats().pending_release_buffers, 2);
    assert_eq!(tr.stats().pending_release_bytes, 512);

    // Unmapping m1 frees `up` (last real consumer!).
    assert_eq!(tr.unmap_buffer(m1).expect("unmap m1"), Some(up));
    assert_eq!(tr.stats().pending_release_buffers, 1);

    // Finishing readback frees `down` (last real consumer!), then double-finish fails.
    assert_eq!(tr.finish_readback(rb).expect("finish rb"), Some(down));
    assert_eq!(
        tr.finish_readback(rb).expect_err("double finish stale").kind,
        GpuErrorKind::StaleHandle
    );
    assert_eq!(tr.stats().active_bytes, 0);
    assert_eq!(tr.stats().pending_release_bytes, 0);
}

#[test]
fn stale_handles_generation_reuse_and_abandoned_readbacks_fail() {
    let mut tr = GpuResourceTracker::new(1024);
    let q = QueueId(0);
    let b1 = tr.allocate_buffer(shared_desc("gen1", 128)).expect("b1");
    assert!(tr.release_buffer(b1).expect("immediate free"));

    // Reuse slot with bumped generation.
    let b2 = tr.allocate_buffer(shared_desc("gen2", 128)).expect("b2");
    assert_eq!(b1.id, b2.id);
    assert_eq!(b2.generation, b1.generation + 1);
    assert_eq!(tr.stats().total_generation_reuses, 1);

    // Every use of old handle fails with StaleHandle.
    assert_eq!(
        tr.host_write(b1, ByteSpan::new(0, 64))
            .expect_err("stale write")
            .kind,
        GpuErrorKind::StaleHandle
    );
    assert_eq!(
        tr.release_buffer(b1).expect_err("stale release").kind,
        GpuErrorKind::StaleHandle
    );

    // Submit on b2, begin readback, cancel submission, retire fence, reuse slot -> readback MUST fail AbandonedGeneration!
    let enc = tr.begin_encoder(q).expect("enc");
    tr.encode_dispatch(
        enc,
        "work",
        &[SubmissionBinding {
            buffer: b2,
            span: SubresourceSpan::Whole,
            group: 0,
            binding: 0,
            access: GpuAccessMode::ReadWrite,
        }],
    )
    .expect("encode");
    let sub = tr.submit(enc, &[]).expect("submit").submission;
    let rb = tr.begin_readback(sub, b2, ByteSpan::new(0, 128)).expect("rb");
    let cancel = tr.cancel_submission(sub).expect("cancel");
    assert_eq!(cancel.invalidated_readbacks, 1);
    assert_eq!(cancel.retiring_bytes, 128);

    // Overlapping submit before cancelled submission retires fails!
    let enc_ov = tr.begin_encoder(q).expect("enc_ov");
    tr.encode_dispatch(
        enc_ov,
        "after_cancel",
        &[SubmissionBinding {
            buffer: b2,
            span: SubresourceSpan::Whole,
            group: 0,
            binding: 0,
            access: GpuAccessMode::ReadWrite,
        }],
    )
    .expect("encode");
    assert_eq!(
        tr.submit(enc_ov, &[]).expect_err("retiring cancel blocks overlap").kind,
        GpuErrorKind::InFlightHazard
    );
    // Waiting on cancelled fence fails AbandonedGeneration.
    assert_eq!(
        tr.submit(enc_ov, &[sub.fence])
            .expect_err("waiting on abandoned fence must fail")
            .kind,
        GpuErrorKind::AbandonedGeneration
    );
    tr.cancel_encoder(enc_ov).expect("cancel enc_ov");

    // Release b2 while cancelled submission is still retiring: stays pinned until fence retires.
    assert!(!tr.release_buffer(b2).expect("deferred until retirement"));
    assert_eq!(tr.stats().retiring_abandoned_bytes, 128);

    // Hardware retires cancelled submission -> bytes freed, slot reused as gen3, rb STILL fails!
    let rep = tr.complete_fence(q, sub.fence.value).expect("retire");
    assert_eq!(rep.retired_abandoned, vec![sub]);
    assert!(rep.retired_completed.is_empty());
    assert_eq!(rep.freed_buffers, vec![b2]);

    let b3 = tr.allocate_buffer(shared_desc("gen3", 128)).expect("b3");
    assert_eq!(b3.id, b2.id);
    assert_eq!(b3.generation, b2.generation + 1);
    assert_eq!(
        tr.finish_readback(rb)
            .expect_err("abandoned readback must fail even after slot reuse")
            .kind,
        GpuErrorKind::AbandonedGeneration
    );
}

#[test]
fn device_loss_invalidates_epoch_and_ignores_late_callbacks() {
    let mut tr = GpuResourceTracker::new(2048);
    let q = QueueId(0);
    let buf = tr.allocate_buffer(shared_desc("live", 256)).expect("buf");
    let map = tr
        .map_buffer(buf, ByteSpan::new(0, 64), HostMapAccess::Write)
        .expect("map");
    let enc = tr.begin_encoder(q).expect("enc");
    tr.encode_dispatch(
        enc,
        "in_flight",
        &[SubmissionBinding {
            buffer: buf,
            span: SubresourceSpan::Bytes(ByteSpan::new(64, 192)),
            group: 0,
            binding: 0,
            access: GpuAccessMode::ReadWrite,
        }],
    )
    .expect("encode");
    let sub = tr.submit(enc, &[]).expect("submit").submission;
    let rb = tr.begin_readback(sub, buf, ByteSpan::new(64, 192)).expect("rb");

    let loss = tr.mark_device_lost("simulated GPU reset");
    assert_eq!(loss.lost_epoch.0, 1);
    assert_eq!(loss.abandoned_submissions, 1);
    assert_eq!(loss.invalidated_maps, 1);
    assert_eq!(loss.orphaned_bytes, 256);

    assert_eq!(
        tr.allocate_buffer(shared_desc("new", 64))
            .expect_err("lost device blocks alloc")
            .kind,
        GpuErrorKind::DeviceLost
    );
    assert_eq!(
        tr.write_mapped(map, 0, 8)
            .expect_err("lost map write fails")
            .kind,
        GpuErrorKind::DeviceLost
    );
    assert_eq!(
        tr.unmap_buffer(map).expect_err("unmap reports device lost").kind,
        GpuErrorKind::DeviceLost
    );

    let rec = tr.recover_device().expect("recover");
    assert_eq!(rec.new_epoch.0, 2);
    assert_eq!(rec.reclaimed_bytes, 256);
    assert_eq!(tr.stats().active_bytes, 0);

    // Late callbacks and old handles from epoch 1 fail without perturbing epoch 2.
    let fresh = tr.allocate_buffer(shared_desc("fresh", 256)).expect("fresh");
    assert_eq!(fresh.epoch.0, 2);
    assert_eq!(
        tr.complete_fence_token(sub.fence)
            .expect_err("late epoch callback ignored")
            .kind,
        GpuErrorKind::AbandonedGeneration
    );
    assert_eq!(
        tr.finish_readback(rb)
            .expect_err("old epoch readback fails")
            .kind,
        GpuErrorKind::AbandonedGeneration
    );
    assert_eq!(
        tr.host_write(buf, ByteSpan::new(0, 64))
            .expect_err("old epoch buffer fails")
            .kind,
        GpuErrorKind::DeviceLost
    );
    tr.host_write(fresh, ByteSpan::new(0, 64))
        .expect("fresh epoch buffer stays usable");
}

#[test]
fn bounded_device_memory_and_tracking_under_repeated_cancellation() {
    let budget = 1024u64;
    let mut tr = GpuResourceTracker::new(budget);
    let q = QueueId(0);

    // Also test OOM enforcement when retiring cancelled buffers fill the budget.
    let b_full = tr.allocate_buffer(shared_desc("full", budget)).expect("full");
    let e_full = tr.begin_encoder(q).expect("e_full");
    tr.encode_dispatch(
        e_full,
        "pin",
        &[SubmissionBinding {
            buffer: b_full,
            span: SubresourceSpan::Whole,
            group: 0,
            binding: 0,
            access: GpuAccessMode::ReadWrite,
        }],
    )
    .expect("encode");
    let s_full = tr.submit(e_full, &[]).expect("submit").submission;
    tr.cancel_submission(s_full).expect("cancel");
    tr.release_buffer(b_full).expect("release deferred");
    let oom = tr.allocate_buffer(shared_desc("oom", 1)).expect_err("must enforce budget");
    assert_eq!(oom.kind, GpuErrorKind::OutOfMemory);
    assert_eq!(oom.code(), Some("E_GPU_OOM"));
    tr.complete_fence(q, s_full.fence.value).expect("retire full");

    // 10,000 repeated alloc + submit + begin_readback + cancel + drop ReadbackHandle + release + retire cycles!
    for _ in 0..10_000 {
        let b = tr.allocate_buffer(shared_desc("iter", 256)).expect("alloc");
        let e = tr.begin_encoder(q).expect("enc");
        tr.encode_dispatch(
            e,
            "work",
            &[SubmissionBinding {
                buffer: b,
                span: SubresourceSpan::Whole,
                group: 0,
                binding: 0,
                access: GpuAccessMode::ReadWrite,
            }],
        )
        .expect("encode");
        let sub = tr.submit(e, &[]).expect("submit").submission;
        let _dropped_rb = tr.begin_readback(sub, b, ByteSpan::new(0, 256)).expect("rb");
        tr.cancel_submission(sub).expect("cancel");
        assert!(!tr.release_buffer(b).expect("deferred release"));
        let rep = tr.complete_fence(q, sub.fence.value).expect("retire");
        assert_eq!(rep.freed_buffers, vec![b]);
    }

    let st = tr.stats();
    assert_eq!(st.active_bytes, 0);
    assert_eq!(st.pending_release_bytes, 0);
    assert_eq!(st.retiring_abandoned_bytes, 0);
    assert_eq!(st.active_submissions, 0);
    assert_eq!(st.retiring_submissions, 0);
    assert_eq!(st.active_readbacks, 0);
    assert_eq!(st.slot_table_len, 1, "pool must reuse single slot");
    assert_eq!(st.peak_bytes, budget);
    assert_eq!(st.abandoned_fence_intervals, 1, "10k contiguous cancels must collapse to 1 interval");
    assert_eq!(st.total_generation_reuses, 10_000);

    // Byte-span arithmetic overflow rejected cleanly.
    let b = tr.allocate_buffer(shared_desc("ov", 64)).expect("ov");
    assert!(tr
        .host_write(b, ByteSpan::new(u64::MAX - 8, 16))
        .is_err());
    assert!(tr.release_buffer(b).expect("free"));
}

#[test]
fn round2_regressions_alternating_cancels_partial_barriers_readbacks_forged_and_cascade() {
    // 1. Alternating cancel / complete stays strictly bounded (<= 64 intervals).
    let mut tr = GpuResourceTracker::new(4096);
    let q0 = QueueId(0);
    let q1 = QueueId(1);
    let mut first_cancelled_rb = None;
    let mut second_live_rb = None;
    for i in 0..5_000u64 {
        let b = tr.allocate_buffer(shared_desc("alt", 128)).expect("alloc");
        let e = tr.begin_encoder(q0).expect("enc");
        tr.encode_dispatch(
            e,
            "step",
            &[SubmissionBinding {
                buffer: b,
                span: SubresourceSpan::Whole,
                group: 0,
                binding: 0,
                access: GpuAccessMode::ReadWrite,
            }],
        )
        .expect("encode");
        let sub = tr.submit(e, &[]).expect("submit").submission;
        let rb = tr.begin_readback(sub, b, ByteSpan::new(0, 128)).expect("rb");
        if i % 2 == 0 {
            tr.cancel_submission(sub).expect("cancel odd");
            if i == 0 {
                first_cancelled_rb = Some(rb);
            }
            assert!(!tr.release_buffer(b).expect("deferred"));
            tr.complete_fence(q0, sub.fence.value).expect("retire");
        } else {
            tr.complete_fence(q0, sub.fence.value).expect("complete");
            if i == 1 {
                second_live_rb = Some((rb, b));
            } else {
                tr.finish_readback(rb).expect("finish");
                assert!(tr.release_buffer(b).expect("free"));
            }
        }
    }
    let st = tr.stats();
    assert!(
        st.abandoned_fence_intervals <= 64,
        "alternating cancels must stay bounded: {}",
        st.abandoned_fence_intervals
    );
    assert_eq!(
        tr.finish_readback(first_cancelled_rb.expect("rb0"))
            .expect_err("compacted cancelled readback must still fail")
            .kind,
        GpuErrorKind::AbandonedGeneration
    );
    // Live unconsumed readback created before compaction MUST still succeed!
    let (live_rb, live_b) = second_live_rb.expect("rb1");
    assert_eq!(
        tr.host_write(live_b, ByteSpan::new(0, 64))
            .expect_err("unconsumed readback must block CPU write")
            .kind,
        GpuErrorKind::InFlightHazard
    );
    tr.finish_readback(live_rb).expect("live readback succeeds");
    tr.host_write(live_b, ByteSpan::new(0, 64))
        .expect("write succeeds after readback finishes");
    assert!(tr.release_buffer(live_b).expect("free live_b"));

    // 2. Partial barriers must not erase unbarriered RAW hazards (both tracker & exclusivity).
    let buf = tr.allocate_buffer(shared_desc("bar", 256)).expect("bar");
    let eb = tr.begin_encoder(q0).expect("eb");
    tr.encode_dispatch(
        eb,
        "w_whole",
        &[SubmissionBinding {
            buffer: buf,
            span: SubresourceSpan::Whole,
            group: 0,
            binding: 0,
            access: GpuAccessMode::ReadWrite,
        }],
    )
    .expect("w_whole");
    let h_c0 = tr
        .encode_dispatch(
            eb,
            "r_col0",
            &[SubmissionBinding {
                buffer: buf,
                span: SubresourceSpan::Column {
                    column_index: 0,
                    range: None,
                },
                group: 0,
                binding: 0,
                access: GpuAccessMode::Read,
            }],
        )
        .expect("r_col0");
    assert_eq!(h_c0[0].kind, GpuHazardKind::ReadAfterWrite);
    let h_c1 = tr
        .encode_dispatch(
            eb,
            "r_col1",
            &[SubmissionBinding {
                buffer: buf,
                span: SubresourceSpan::Column {
                    column_index: 1,
                    range: None,
                },
                group: 0,
                binding: 0,
                access: GpuAccessMode::Read,
            }],
        )
        .expect("r_col1");
    assert_eq!(h_c1.len(), 1, "column 1 must retain RAW hazard after column 0 barrier");
    tr.cancel_encoder(eb).expect("cancel eb");

    let mut ex = GpuBindingExclusivity::new();
    ex.record_dispatch(&GpuDispatchSpec {
        name: "w_128".into(),
        bindings: vec![GpuResourceBinding {
            resource: GpuResourceTarget::ByteRange { buffer_id: 3, offset: 0, len: 128 },
            group: 0,
            binding: 0,
            access: GpuAccessMode::ReadWrite,
        }],
    })
    .expect("w_128");
    let p_lo = ex
        .record_dispatch(&GpuDispatchSpec {
            name: "r_lo".into(),
            bindings: vec![GpuResourceBinding {
                resource: GpuResourceTarget::ByteRange { buffer_id: 3, offset: 0, len: 64 },
                group: 0,
                binding: 0,
                access: GpuAccessMode::Read,
            }],
        })
        .expect("r_lo");
    assert_eq!(p_lo.hazards.len(), 1);
    let p_hi = ex
        .record_dispatch(&GpuDispatchSpec {
            name: "r_hi".into(),
            bindings: vec![GpuResourceBinding {
                resource: GpuResourceTarget::ByteRange { buffer_id: 3, offset: 64, len: 64 },
                group: 0,
                binding: 0,
                access: GpuAccessMode::Read,
            }],
        })
        .expect("r_hi");
    assert_eq!(p_hi.hazards.len(), 1, "[64..128) must retain RAW hazard after [0..64) barrier");

    // 3. Forged/mismatched SubmissionHandle & ReadbackHandle rejected; fence 0 rejected.
    assert!(tr.complete_fence(q0, 0).is_err());
    let e_live = tr.begin_encoder(q0).expect("e_live");
    tr.encode_dispatch(
        e_live,
        "w",
        &[SubmissionBinding {
            buffer: buf,
            span: SubresourceSpan::Bytes(ByteSpan::new(0, 64)),
            group: 0,
            binding: 0,
            access: GpuAccessMode::ReadWrite,
        }],
    )
    .expect("encode");
    let s_live = tr.submit(e_live, &[]).expect("submit").submission;
    let mut zero_sub = s_live;
    zero_sub.fence.value = 0;
    assert_eq!(
        tr.begin_readback(zero_sub, buf, ByteSpan::new(0, 32))
            .expect_err("fence 0 must fail")
            .kind,
        GpuErrorKind::StaleHandle
    );
    let mut bad_sub = s_live;
    bad_sub.id += 100;
    assert_eq!(
        tr.begin_readback(bad_sub, buf, ByteSpan::new(0, 32))
            .expect_err("forged sub id must fail")
            .kind,
        GpuErrorKind::StaleHandle
    );
    let real_rb = tr.begin_readback(s_live, buf, ByteSpan::new(0, 32)).expect("real rb");
    let mut bad_span_rb = real_rb;
    bad_span_rb.span = ByteSpan::new(0, 64);
    assert_eq!(
        tr.cancel_readback(bad_span_rb)
            .expect_err("tampered cancel_readback must fail")
            .kind,
        GpuErrorKind::StaleHandle
    );
    tr.complete_fence(q0, s_live.fence.value).expect("complete s_live");
    assert_eq!(
        tr.finish_readback(bad_span_rb)
            .expect_err("tampered finish_readback span must fail")
            .kind,
        GpuErrorKind::StaleHandle
    );
    tr.finish_readback(real_rb).expect("untampered readback still works");

    // 4. Same-queue FIFO and cross-queue dependent consumers cascade-invalidate on producer cancel;
    //    disjoint consumers remain valid!
    let e_p = tr.begin_encoder(q0).expect("e_p");
    tr.encode_dispatch(
        e_p,
        "prod",
        &[SubmissionBinding {
            buffer: buf,
            span: SubresourceSpan::Bytes(ByteSpan::new(0, 64)),
            group: 0,
            binding: 0,
            access: GpuAccessMode::ReadWrite,
        }],
    )
    .expect("prod");
    let s_p = tr.submit(e_p, &[]).expect("s_p").submission;

    let e_fifo = tr.begin_encoder(q0).expect("e_fifo");
    tr.encode_dispatch(
        e_fifo,
        "fifo_cons",
        &[SubmissionBinding {
            buffer: buf,
            span: SubresourceSpan::Bytes(ByteSpan::new(0, 64)),
            group: 0,
            binding: 0,
            access: GpuAccessMode::Read,
        }],
    )
    .expect("fifo_cons");
    let s_fifo = tr.submit(e_fifo, &[]).expect("s_fifo").submission;
    let rb_fifo = tr.begin_readback(s_fifo, buf, ByteSpan::new(0, 64)).expect("rb_fifo");

    let e_disj = tr.begin_encoder(q1).expect("e_disj");
    tr.encode_dispatch(
        e_disj,
        "disjoint_ok",
        &[SubmissionBinding {
            buffer: buf,
            span: SubresourceSpan::Bytes(ByteSpan::new(128, 64)),
            group: 0,
            binding: 0,
            access: GpuAccessMode::ReadWrite,
        }],
    )
    .expect("disjoint");
    let s_disj = tr.submit(e_disj, &[]).expect("s_disj").submission;
    let rb_disj = tr.begin_readback(s_disj, buf, ByteSpan::new(128, 64)).expect("rb_disj");

    let cancel = tr.cancel_submission(s_p).expect("cancel prod");
    assert_eq!(cancel.cascaded_submissions, vec![s_fifo]);
    tr.complete_fence(q0, s_fifo.fence.value).expect("retire q0");
    assert_eq!(
        tr.finish_readback(rb_fifo)
            .expect_err("FIFO dependent readback must fail AbandonedGeneration")
            .kind,
        GpuErrorKind::AbandonedGeneration
    );
    tr.complete_fence(q1, s_disj.fence.value).expect("complete q1");
    tr.finish_readback(rb_disj).expect("disjoint consumer stays valid");
    assert!(tr.release_buffer(buf).expect("free bar"));
}
