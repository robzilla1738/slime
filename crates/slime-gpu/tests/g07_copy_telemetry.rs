//! Failing-first proof for G07 `GpuExecutionSession::copy_buffer` telemetry.

use std::collections::BTreeMap;

use slime_gpu::{
    AsyncPollStatus, BufferDesc, BufferUsage, ByteSpan, CompiledPipelineInfo, DispatchMode,
    FeatureRequest, GpuBackendDriver, GpuBackendKind, GpuDeviceClass, GpuDeviceInfo,
    GpuDeviceLimits, GpuError, GpuErrorKind, GpuExecutionSession, GpuFeatureFlags, MemoryKind,
    QueueId, TransferKind,
};

struct CopyDriver {
    info: GpuDeviceInfo,
    buffers: BTreeMap<u32, Vec<u8>>,
    next_fence: u64,
    allow_copy: bool,
}

impl CopyDriver {
    fn new(allow_copy: bool) -> Self {
        Self {
            info: GpuDeviceInfo {
                backend: GpuBackendKind::Metal,
                device_name: "copy-probe".into(),
                vendor: "test".into(),
                vendor_id: 1,
                device_id: 1,
                architecture: "test".into(),
                driver_version: "1.0".into(),
                device_class: GpuDeviceClass::IntegratedGpu,
                limits: GpuDeviceLimits::default(),
                features: GpuFeatureFlags::TIMESTAMP_QUERY,
            },
            buffers: BTreeMap::new(),
            next_fence: 1,
            allow_copy,
        }
    }
}

impl GpuBackendDriver for CopyDriver {
    fn device_info(&self) -> &GpuDeviceInfo {
        &self.info
    }
    fn alloc_buffer(&mut self, id: u32, desc: &BufferDesc) -> Result<(), GpuError> {
        self.buffers.insert(id, vec![0u8; desc.byte_size as usize]);
        Ok(())
    }
    fn release_buffer(&mut self, id: u32) -> Result<(), GpuError> {
        self.buffers.remove(&id);
        Ok(())
    }
    fn write_buffer(&mut self, id: u32, off: u64, data: &[u8]) -> Result<(), GpuError> {
        let buf = self.buffers.get_mut(&id).ok_or_else(|| GpuError::new(GpuErrorKind::StaleHandle, "bad"))?;
        buf[off as usize..off as usize + data.len()].copy_from_slice(data);
        Ok(())
    }
    fn read_buffer(&mut self, id: u32, off: u64, len: u64) -> Result<Vec<u8>, GpuError> {
        let buf = self.buffers.get(&id).ok_or_else(|| GpuError::new(GpuErrorKind::StaleHandle, "bad"))?;
        Ok(buf[off as usize..off as usize + len as usize].to_vec())
    }
    fn compile_pipeline(&mut self, id: u32, entry: &str, wg: [u32; 3], _: &[u8]) -> Result<CompiledPipelineInfo, GpuError> {
        Ok(CompiledPipelineInfo {
            pipeline_id: id,
            entry_name: entry.into(),
            workgroup_size: wg,
        })
    }
    fn submit_dispatch(
        &mut self, _: QueueId, _: u32, _: DispatchMode, _: &[(u32, u64)], _: &[u64], _: bool, _: bool,
    ) -> Result<(u64, Option<u64>), GpuError> {
        let f = self.next_fence;
        self.next_fence += 1;
        Ok((f, Some(1)))
    }
    fn submit_copy(
        &mut self,
        _queue: QueueId,
        _kind: TransferKind,
        src_driver_id: u32,
        src_offset: u64,
        dst_driver_id: u32,
        dst_offset: u64,
        len: u64,
        _wait_fences: &[u64],
        _record_timestamps: bool,
        _async_mode: bool,
    ) -> Result<(u64, Option<u64>), GpuError> {
        if !self.allow_copy {
            return Err(GpuError::new(GpuErrorKind::Unsupported, "no copy"));
        }
        let bytes = self.read_buffer(src_driver_id, src_offset, len)?;
        self.write_buffer(dst_driver_id, dst_offset, &bytes)?;
        let f = self.next_fence;
        self.next_fence += 1;
        Ok((f, Some(5)))
    }
    fn poll_fence(&mut self, _: u64) -> Result<AsyncPollStatus<Option<u64>>, GpuError> {
        Ok(AsyncPollStatus::Ready(Some(5)))
    }
    fn wait_fence(&mut self, _: u64) -> Result<Option<u64>, GpuError> {
        Ok(Some(5))
    }
    fn recover_device(&mut self) -> Result<(), GpuError> {
        self.buffers.clear();
        Ok(())
    }
}

#[test]
fn copy_buffer_records_exact_transfer_stats_and_rejects_bad_copies() {
    let mut sess = GpuExecutionSession::new(CopyDriver::new(true), 1024 * 1024, FeatureRequest::default())
        .expect("session");
    let copy_rw = BufferUsage::COPY_SRC
        .union(BufferUsage::COPY_DST)
        .union(BufferUsage::HOST_WRITE);
    let upload = sess
        .create_buffer(BufferDesc {
            label: "upload".into(),
            byte_size: 64,
            usage: copy_rw,
            memory: MemoryKind::StagingUpload,
        })
        .expect("upload");
    let dev_a = sess
        .create_buffer(BufferDesc {
            label: "dev_a".into(),
            byte_size: 64,
            usage: BufferUsage::COPY_SRC.union(BufferUsage::COPY_DST),
            memory: MemoryKind::DeviceLocal,
        })
        .expect("dev_a");
    let dev_b = sess
        .create_buffer(BufferDesc {
            label: "dev_b".into(),
            byte_size: 64,
            usage: BufferUsage::COPY_SRC.union(BufferUsage::COPY_DST),
            memory: MemoryKind::DeviceLocal,
        })
        .expect("dev_b");
    let readback = sess
        .create_buffer(BufferDesc {
            label: "readback".into(),
            byte_size: 64,
            usage: BufferUsage::COPY_DST,
            memory: MemoryKind::StagingReadback,
        })
        .expect("readback");

    let payload = [42u8; 32];
    sess.write_buffer(upload, 0, &payload).expect("write");
    let q = QueueId(0);
    // StagingUpload -> DeviceLocal counts as upload.
    sess.copy_buffer(q, upload, ByteSpan::new(0, 32), dev_a, ByteSpan::new(0, 32), &[], true, false)
        .expect("upload copy");
    // DeviceLocal -> DeviceLocal counts as device copy.
    sess.copy_buffer(q, dev_a, ByteSpan::new(0, 32), dev_b, ByteSpan::new(16, 32), &[], true, false)
        .expect("device copy");
    // DeviceLocal -> StagingReadback counts as readback.
    sess.copy_buffer(q, dev_b, ByteSpan::new(16, 32), readback, ByteSpan::new(0, 32), &[], true, false)
        .expect("readback copy");

    let stats = sess.transfer_stats();
    assert_eq!(stats.bytes_uploaded, 64);
    assert_eq!(stats.bytes_device_copied, 32);
    assert_eq!(stats.bytes_readback, 32);

    // Negative controls: overlapping self-copy and unsupported driver must not charge bytes.
    assert!(sess
        .copy_buffer(q, dev_a, ByteSpan::new(0, 16), dev_a, ByteSpan::new(8, 16), &[], false, false)
        .is_err());
    assert_eq!(sess.transfer_stats().bytes_device_copied, 32);

    let mut unsupported =
        GpuExecutionSession::new(CopyDriver::new(false), 1024 * 1024, FeatureRequest::default())
            .expect("unsupported session");
    let u_a = unsupported
        .create_buffer(BufferDesc {
            label: "a".into(),
            byte_size: 16,
            usage: BufferUsage::COPY_SRC,
            memory: MemoryKind::DeviceLocal,
        })
        .expect("u_a");
    let u_b = unsupported
        .create_buffer(BufferDesc {
            label: "b".into(),
            byte_size: 16,
            usage: BufferUsage::COPY_DST,
            memory: MemoryKind::DeviceLocal,
        })
        .expect("u_b");
    let err = unsupported
        .copy_buffer(q, u_a, ByteSpan::whole(16), u_b, ByteSpan::whole(16), &[], false, false)
        .expect_err("driver without submit_copy must fail closed");
    assert_eq!(err.kind, GpuErrorKind::Unsupported);
    assert_eq!(unsupported.transfer_stats().bytes_device_copied, 0);
}
