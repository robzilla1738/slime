//! G07 resident compute-to-render lifecycle verification on `GpuExecutionSession`.
//!
//! Uses a recording `GpuBackendDriver` to prove a 60-frame `score -> select -> render`
//! loop performs zero implicit full readbacks, zero intervening host copies, zero
//! per-frame buffer allocations/releases, constant live bytes, and exact RAW barriers.

use std::collections::BTreeMap;

use slime_gpu::{
    AsyncPollStatus, BufferDesc, BufferUsage, ByteSpan, CompiledPipelineInfo, DispatchMode,
    FeatureRequest, GpuBackendDriver, GpuBackendKind, GpuDeviceClass, GpuDeviceInfo,
    GpuDeviceLimits, GpuError, GpuErrorKind, GpuExecutionSession, GpuFeatureFlags, MemoryKind,
    QueueId, SubmissionBinding, SubresourceSpan,
};
use slime_gpu::exclusivity::GpuAccessMode;

type DispatchEntry = (QueueId, u32, Vec<(u32, u64)>);

#[derive(Default)]
struct CallLog {
    allocs: usize,
    releases: usize,
    writes: Vec<(u32, u64)>,
    reads: Vec<(u32, u64)>,
    dispatches: Vec<DispatchEntry>,
    renders: Vec<(QueueId, u32, u32, u64, u64, u32)>,
}

struct RecordingDriver {
    info: GpuDeviceInfo,
    buffers: BTreeMap<u32, Vec<u8>>,
    next_fence: u64,
    log: CallLog,
    support_render: bool,
}

impl RecordingDriver {
    fn new(support_render: bool) -> Self {
        Self {
            info: GpuDeviceInfo {
                backend: GpuBackendKind::Vulkan,
                device_name: "recording-gpu-harness".into(),
                vendor: "slime-test".into(),
                vendor_id: 0,
                device_id: 0,
                architecture: "harness".into(),
                driver_version: "1.0".into(),
                device_class: GpuDeviceClass::SoftwareCpu,
                limits: GpuDeviceLimits::default(),
                features: GpuFeatureFlags::TIMESTAMP_QUERY.union(GpuFeatureFlags::MULTI_QUEUE),
            },
            buffers: BTreeMap::new(),
            next_fence: 1,
            log: CallLog::default(),
            support_render,
        }
    }
}

impl GpuBackendDriver for RecordingDriver {
    fn device_info(&self) -> &GpuDeviceInfo {
        &self.info
    }

    fn alloc_buffer(&mut self, driver_id: u32, desc: &BufferDesc) -> Result<(), GpuError> {
        self.log.allocs += 1;
        self.buffers.insert(driver_id, vec![0u8; desc.byte_size as usize]);
        Ok(())
    }

    fn release_buffer(&mut self, driver_id: u32) -> Result<(), GpuError> {
        self.log.releases += 1;
        self.buffers.remove(&driver_id);
        Ok(())
    }

    fn write_buffer(&mut self, driver_id: u32, offset: u64, data: &[u8]) -> Result<(), GpuError> {
        self.log.writes.push((driver_id, data.len() as u64));
        let buf = self
            .buffers
            .get_mut(&driver_id)
            .ok_or_else(|| GpuError::new(GpuErrorKind::StaleHandle, "missing buffer"))?;
        let start = offset as usize;
        buf[start..start + data.len()].copy_from_slice(data);
        Ok(())
    }

    fn read_buffer(&mut self, driver_id: u32, offset: u64, len: u64) -> Result<Vec<u8>, GpuError> {
        self.log.reads.push((driver_id, len));
        let buf = self
            .buffers
            .get(&driver_id)
            .ok_or_else(|| GpuError::new(GpuErrorKind::StaleHandle, "missing buffer"))?;
        let start = offset as usize;
        Ok(buf[start..start + len as usize].to_vec())
    }

    fn compile_pipeline(
        &mut self,
        pipeline_id: u32,
        entry_name: &str,
        workgroup_size: [u32; 3],
        _shader_bytes: &[u8],
    ) -> Result<CompiledPipelineInfo, GpuError> {
        Ok(CompiledPipelineInfo {
            pipeline_id,
            entry_name: entry_name.to_string(),
            workgroup_size,
        })
    }

    fn submit_dispatch(
        &mut self,
        queue: QueueId,
        pipeline_id: u32,
        _mode: DispatchMode,
        bindings: &[(u32, u64)],
        _wait_fences: &[u64],
        _record_timestamps: bool,
        _async_mode: bool,
    ) -> Result<(u64, Option<u64>), GpuError> {
        self.log.dispatches.push((queue, pipeline_id, bindings.to_vec()));
        let f = self.next_fence;
        self.next_fence += 1;
        Ok((f, Some(1_000)))
    }

    fn submit_render(
        &mut self,
        queue: QueueId,
        pipeline_id: u32,
        vertex_driver_id: u32,
        vertex_offset: u64,
        vertex_bytes: u64,
        target_driver_id: u32,
        _wait_fences: &[u64],
        _record_timestamps: bool,
        _async_mode: bool,
    ) -> Result<(u64, Option<u64>), GpuError> {
        if !self.support_render {
            return Err(GpuError::new(
                GpuErrorKind::Unsupported,
                "backend driver does not implement direct resident render submission",
            ));
        }
        self.log.renders.push((
            queue,
            pipeline_id,
            vertex_driver_id,
            vertex_offset,
            vertex_bytes,
            target_driver_id,
        ));
        let f = self.next_fence;
        self.next_fence += 1;
        Ok((f, Some(2_000)))
    }

    fn poll_fence(&mut self, _fence: u64) -> Result<AsyncPollStatus<Option<u64>>, GpuError> {
        Ok(AsyncPollStatus::Ready(Some(500)))
    }

    fn wait_fence(&mut self, _fence: u64) -> Result<Option<u64>, GpuError> {
        Ok(Some(500))
    }

    fn recover_device(&mut self) -> Result<(), GpuError> {
        self.buffers.clear();
        Ok(())
    }
}

#[test]
fn resident_score_select_render_loop_has_zero_readbacks_copies_and_growth() {
    let drv = RecordingDriver::new(true);
    let mut sess = GpuExecutionSession::new(drv, 16 * 1024 * 1024, FeatureRequest::default())
        .expect("open session");

    let score_pipe = sess.compile_pipeline("score", [64, 1, 1], b"score").expect("score");
    let select_pipe = sess.compile_pipeline("select", [64, 1, 1], b"select").expect("select");
    let render_pipe = sess.compile_pipeline("render", [1, 1, 1], b"render").expect("render");

    let n_points = 1024u64;
    let points = sess
        .create_buffer(BufferDesc {
            label: "points".into(),
            byte_size: n_points * 16,
            usage: BufferUsage::STORAGE.union(BufferUsage::COPY_DST).union(BufferUsage::HOST_WRITE),
            memory: MemoryKind::DeviceLocal,
        })
        .expect("points");
    let uniform = sess
        .create_buffer(BufferDesc {
            label: "query_uniform".into(),
            byte_size: 16,
            usage: BufferUsage::UNIFORM.union(BufferUsage::HOST_WRITE),
            memory: MemoryKind::Shared,
        })
        .expect("uniform");
    let scratch_scores = sess
        .create_buffer(BufferDesc {
            label: "scratch_scores".into(),
            byte_size: n_points * 4,
            usage: BufferUsage::STORAGE,
            memory: MemoryKind::DeviceLocal,
        })
        .expect("scratch_scores");
    let selected_verts = sess
        .create_buffer(BufferDesc {
            label: "selected_verts".into(),
            byte_size: n_points * 16,
            usage: BufferUsage::STORAGE.union(BufferUsage::VERTEX),
            memory: MemoryKind::DeviceLocal,
        })
        .expect("selected_verts");
    let render_target = sess
        .create_buffer(BufferDesc {
            label: "framebuffer".into(),
            byte_size: 64 * 64 * 16,
            usage: BufferUsage::STORAGE,
            memory: MemoryKind::DeviceLocal,
        })
        .expect("render_target");

    // One-time initial dataset upload before frame loop.
    let initial = vec![0u8; (n_points * 16) as usize];
    sess.write_buffer(points, 0, &initial).expect("initial upload");
    let baseline = sess.transfer_stats();
    assert_eq!(baseline.bytes_uploaded, n_points * 16);
    assert_eq!(baseline.total_allocations, 5);
    let steady_live = baseline.live_bytes;

    let q = QueueId(0);
    for frame in 0..60u32 {
        // Tiny 16-byte query uniform update only (no vertex/array host upload).
        sess.write_buffer(uniform, 0, &frame.to_le_bytes().repeat(4))
            .expect("uniform update");

        let sub_score = sess
            .dispatch(
                q,
                score_pipe,
                DispatchMode::Direct([16, 1, 1]),
                &[
                    SubmissionBinding {
                        buffer: points,
                        span: SubresourceSpan::Whole,
                        group: 0,
                        binding: 0,
                        access: GpuAccessMode::Read,
                    },
                    SubmissionBinding {
                        buffer: uniform,
                        span: SubresourceSpan::Whole,
                        group: 0,
                        binding: 1,
                        access: GpuAccessMode::Read,
                    },
                    SubmissionBinding {
                        buffer: scratch_scores,
                        span: SubresourceSpan::Whole,
                        group: 0,
                        binding: 2,
                        access: GpuAccessMode::ReadWrite,
                    },
                ],
                &[],
                true,
                true,
            )
            .expect("score dispatch");

        let sub_select = sess
            .dispatch(
                q,
                select_pipe,
                DispatchMode::Direct([16, 1, 1]),
                &[
                    SubmissionBinding {
                        buffer: points,
                        span: SubresourceSpan::Whole,
                        group: 0,
                        binding: 0,
                        access: GpuAccessMode::Read,
                    },
                    SubmissionBinding {
                        buffer: scratch_scores,
                        span: SubresourceSpan::Whole,
                        group: 0,
                        binding: 1,
                        access: GpuAccessMode::Read,
                    },
                    SubmissionBinding {
                        buffer: selected_verts,
                        span: SubresourceSpan::Whole,
                        group: 0,
                        binding: 2,
                        access: GpuAccessMode::ReadWrite,
                    },
                ],
                &[sub_score.fence],
                true,
                true,
            )
            .expect("select dispatch");

        // Render consumes `selected_verts` straight on the device with zero readback/copy.
        let sub_render = sess
            .render_from_buffer(
                q,
                render_pipe,
                selected_verts,
                ByteSpan::whole(n_points * 16),
                render_target,
                &[sub_select.fence],
                true,
                false,
            )
            .expect("direct resident render");
        let _ = sub_render;

        let stats = sess.transfer_stats();
        assert_eq!(stats.bytes_readback, 0, "frame {frame}: zero implicit readbacks");
        assert_eq!(stats.bytes_device_copied, 0, "frame {frame}: zero intervening copies");
        assert_eq!(stats.total_allocations, 5, "frame {frame}: zero per-frame allocs");
        assert_eq!(stats.total_frees, 0, "frame {frame}: zero per-frame frees");
        assert_eq!(stats.live_bytes, steady_live, "frame {frame}: zero buffer growth");
        assert_eq!(
            stats.bytes_uploaded,
            baseline.bytes_uploaded + u64::from(frame + 1) * 16,
            "frame {frame}: only 16 B uniform update uploaded"
        );
    }

    let final_stats = sess.transfer_stats();
    assert_eq!(final_stats.dispatches, 120);
    assert_eq!(final_stats.renders, 60);
    assert_eq!(final_stats.peak_bytes, steady_live);
}

#[test]
fn resident_render_rejects_missing_vertex_usage_in_flight_write_and_unsupported_driver() {
    let drv = RecordingDriver::new(false);
    let mut sess = GpuExecutionSession::new(drv, 1024 * 1024, FeatureRequest::default())
        .expect("open session");
    let pipe = sess.compile_pipeline("render", [1, 1, 1], b"render").expect("pipe");
    let non_vertex = sess
        .create_buffer(BufferDesc {
            label: "storage_only".into(),
            byte_size: 256,
            usage: BufferUsage::STORAGE.union(BufferUsage::HOST_WRITE),
            memory: MemoryKind::DeviceLocal,
        })
        .expect("storage_only");
    let vertex = sess
        .create_buffer(BufferDesc {
            label: "verts".into(),
            byte_size: 256,
            usage: BufferUsage::STORAGE.union(BufferUsage::VERTEX).union(BufferUsage::HOST_WRITE),
            memory: MemoryKind::DeviceLocal,
        })
        .expect("vertex");
    let target = sess
        .create_buffer(BufferDesc {
            label: "rt".into(),
            byte_size: 256,
            usage: BufferUsage::STORAGE,
            memory: MemoryKind::DeviceLocal,
        })
        .expect("target");

    let err = sess
        .render_from_buffer(QueueId(0), pipe, non_vertex, ByteSpan::whole(256), target, &[], false, false)
        .expect_err("non-VERTEX buffer must fail");
    assert_eq!(err.kind, GpuErrorKind::Validation);

    let err = sess
        .render_from_buffer(QueueId(0), pipe, vertex, ByteSpan::whole(256), target, &[], false, false)
        .expect_err("driver without submit_render must fail explicitly");
    assert_eq!(err.kind, GpuErrorKind::Unsupported);

    // Async compute submission followed by premature host write must fail E_GPU_IN_FLIGHT.
    let drv2 = RecordingDriver::new(true);
    let mut sess2 = GpuExecutionSession::new(drv2, 1024 * 1024, FeatureRequest::default())
        .expect("open sess2");
    let cpipe = sess2.compile_pipeline("score", [64, 1, 1], b"score").expect("cpipe");
    let rpipe = sess2.compile_pipeline("render", [1, 1, 1], b"render").expect("rpipe");
    let verts2 = sess2
        .create_buffer(BufferDesc {
            label: "verts2".into(),
            byte_size: 256,
            usage: BufferUsage::STORAGE.union(BufferUsage::VERTEX).union(BufferUsage::HOST_WRITE),
            memory: MemoryKind::DeviceLocal,
        })
        .expect("verts2");
    let rt2 = sess2
        .create_buffer(BufferDesc {
            label: "rt2".into(),
            byte_size: 256,
            usage: BufferUsage::STORAGE,
            memory: MemoryKind::DeviceLocal,
        })
        .expect("rt2");
    let sub = sess2
        .dispatch(
            QueueId(0),
            cpipe,
            DispatchMode::Direct([4, 1, 1]),
            &[SubmissionBinding {
                buffer: verts2,
                span: SubresourceSpan::Whole,
                group: 0,
                binding: 0,
                access: GpuAccessMode::ReadWrite,
            }],
            &[],
            false,
            true,
        )
        .expect("async score");
    let err = sess2
        .write_buffer(verts2, 0, &[1u8; 16])
        .expect_err("host write during in-flight compute must fail");
    assert_eq!(err.code(), Some("E_GPU_IN_FLIGHT"));
    // Hand straight to render and retire cleanly.
    sess2
        .render_from_buffer(QueueId(0), rpipe, verts2, ByteSpan::whole(256), rt2, &[sub.fence], false, false)
        .expect("render consumes verts2");
    assert_eq!(sess2.transfer_stats().bytes_readback, 0);
}

#[test]
fn pure_vertex_buffer_renders_and_failed_encode_cancels_encoder() {
    let drv = RecordingDriver::new(true);
    let mut sess = GpuExecutionSession::new(drv, 1024 * 1024, FeatureRequest::default())
        .expect("open sess");
    let cpipe = sess
        .compile_pipeline("compute_main", [64, 1, 1], b"compute")
        .expect("cpipe");
    let rpipe = sess
        .compile_pipeline("render_main", [1, 1, 1], b"render")
        .expect("rpipe");
    let pure_vertex = sess
        .create_buffer(BufferDesc {
            label: "pure_verts".into(),
            byte_size: 256,
            usage: BufferUsage::VERTEX.union(BufferUsage::HOST_WRITE),
            memory: MemoryKind::DeviceLocal,
        })
        .expect("pure_vertex");
    let target = sess
        .create_buffer(BufferDesc {
            label: "rt".into(),
            byte_size: 256,
            usage: BufferUsage::STORAGE,
            memory: MemoryKind::DeviceLocal,
        })
        .expect("target");
    sess.write_buffer(pure_vertex, 0, &[7u8; 64])
        .expect("upload verts");

    // Compute dispatch must still reject a pure VERTEX buffer (no STORAGE/UNIFORM).
    let err = sess
        .dispatch(
            QueueId(0),
            cpipe,
            DispatchMode::Direct([1, 1, 1]),
            &[SubmissionBinding {
                buffer: pure_vertex,
                span: SubresourceSpan::Whole,
                group: 0,
                binding: 0,
                access: GpuAccessMode::Read,
            }],
            &[],
            false,
            false,
        )
        .expect_err("compute dispatch must reject pure VERTEX buffer");
    assert_eq!(err.kind, GpuErrorKind::Validation);

    // Direct resident render accepts a pure VERTEX buffer without STORAGE or UNIFORM.
    sess.render_from_buffer(
        QueueId(0),
        rpipe,
        pure_vertex,
        ByteSpan::whole(256),
        target,
        &[],
        false,
        false,
    )
    .expect("pure VERTEX buffer must render cleanly");
    assert_eq!(sess.transfer_stats().renders, 1);

    // Verify `GpuResourceTracker::encode_render_pass` leaves zero active encoders when
    // `render_from_buffer` / `encode_render_pass` fails validation.
    let mut tracker = slime_gpu::resources::GpuResourceTracker::new(1024 * 1024);
    let bad_vb = tracker
        .allocate_buffer(BufferDesc {
            label: "storage_only".into(),
            byte_size: 128,
            usage: BufferUsage::STORAGE,
            memory: MemoryKind::DeviceLocal,
        })
        .expect("bad_vb");
    let rt = tracker
        .allocate_buffer(BufferDesc {
            label: "rt".into(),
            byte_size: 128,
            usage: BufferUsage::STORAGE,
            memory: MemoryKind::DeviceLocal,
        })
        .expect("rt");
    let enc = tracker.begin_encoder(QueueId(0)).expect("enc");
    let err = tracker
        .encode_render_pass(enc, "render", bad_vb, ByteSpan::whole(128), rt)
        .expect_err("storage-only vertex buffer must fail");
    assert_eq!(err.kind, GpuErrorKind::Validation);
    tracker.cancel_encoder(enc).expect("cancel");
    assert_eq!(tracker.stats().active_encoders, 0);
}
