//! Blind adversarial tests for G07 `GpuExecutionSession::render_from_buffer` and `encode_render_pass`.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use slime_gpu::{
    AsyncPollStatus, BufferDesc, BufferUsage, ByteSpan, CompiledPipelineInfo, DispatchMode,
    FeatureRequest, GpuBackendDriver, GpuBackendKind, GpuDeviceClass, GpuDeviceInfo,
    GpuDeviceLimits, GpuError, GpuErrorKind, GpuExecutionSession, GpuFeatureFlags, MemoryKind,
    QueueId,
};

struct ToggleDriver {
    info: GpuDeviceInfo,
    buffers: BTreeMap<u32, Vec<u8>>,
    next_fence: u64,
    fail_next_render: Arc<AtomicBool>,
}

impl ToggleDriver {
    fn new(fail_next_render: Arc<AtomicBool>) -> Self {
        Self {
            info: GpuDeviceInfo {
                backend: GpuBackendKind::Vulkan,
                device_name: "toggle-gpu-harness".into(),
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
            fail_next_render,
        }
    }
}

impl GpuBackendDriver for ToggleDriver {
    fn device_info(&self) -> &GpuDeviceInfo {
        &self.info
    }

    fn alloc_buffer(&mut self, driver_id: u32, desc: &BufferDesc) -> Result<(), GpuError> {
        self.buffers.insert(driver_id, vec![0u8; desc.byte_size as usize]);
        Ok(())
    }

    fn release_buffer(&mut self, driver_id: u32) -> Result<(), GpuError> {
        self.buffers.remove(&driver_id);
        Ok(())
    }

    fn write_buffer(&mut self, driver_id: u32, offset: u64, data: &[u8]) -> Result<(), GpuError> {
        let buf = self
            .buffers
            .get_mut(&driver_id)
            .ok_or_else(|| GpuError::new(GpuErrorKind::StaleHandle, "missing buffer"))?;
        let s = offset as usize;
        buf[s..s + data.len()].copy_from_slice(data);
        Ok(())
    }

    fn read_buffer(&mut self, driver_id: u32, offset: u64, len: u64) -> Result<Vec<u8>, GpuError> {
        let buf = self
            .buffers
            .get(&driver_id)
            .ok_or_else(|| GpuError::new(GpuErrorKind::StaleHandle, "missing buffer"))?;
        let s = offset as usize;
        Ok(buf[s..s + len as usize].to_vec())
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
        _queue: QueueId,
        _pipeline_id: u32,
        _mode: DispatchMode,
        _bindings: &[(u32, u64)],
        _wait_fences: &[u64],
        _record_timestamps: bool,
        _async_mode: bool,
    ) -> Result<(u64, Option<u64>), GpuError> {
        let f = self.next_fence;
        self.next_fence += 1;
        Ok((f, Some(100)))
    }

    fn submit_render(
        &mut self,
        _queue: QueueId,
        _pipeline_id: u32,
        _vertex_driver_id: u32,
        _vertex_offset: u64,
        _vertex_bytes: u64,
        _target_driver_id: u32,
        _wait_fences: &[u64],
        _record_timestamps: bool,
        _async_mode: bool,
    ) -> Result<(u64, Option<u64>), GpuError> {
        if self.fail_next_render.swap(false, Ordering::SeqCst) {
            return Err(GpuError::new(GpuErrorKind::QueueFault, "injected render failure"));
        }
        let f = self.next_fence;
        self.next_fence += 1;
        Ok((f, Some(200)))
    }

    fn poll_fence(&mut self, _fence: u64) -> Result<AsyncPollStatus<Option<u64>>, GpuError> {
        Ok(AsyncPollStatus::Ready(Some(100)))
    }

    fn wait_fence(&mut self, _fence: u64) -> Result<Option<u64>, GpuError> {
        Ok(Some(100))
    }

    fn recover_device(&mut self) -> Result<(), GpuError> {
        self.buffers.clear();
        Ok(())
    }
}

#[test]
fn render_from_buffer_rejects_alias_oob_bad_target_and_rolls_back_driver_failure() -> Result<(), String> {
    let fail_flag = Arc::new(AtomicBool::new(false));
    let mut sess = GpuExecutionSession::new(
        ToggleDriver::new(Arc::clone(&fail_flag)),
        1024 * 1024,
        FeatureRequest::default(),
    )
    .map_err(|e| format!("open session: {e:?}"))?;
    let rpipe = sess
        .compile_pipeline("render", [1, 1, 1], b"render")
        .map_err(|e| format!("compile: {e:?}"))?;
    let dual = sess
        .create_buffer(BufferDesc {
            label: "dual".into(),
            byte_size: 256,
            usage: BufferUsage::VERTEX
                .union(BufferUsage::STORAGE)
                .union(BufferUsage::HOST_WRITE),
            memory: MemoryKind::DeviceLocal,
        })
        .map_err(|e| format!("create dual: {e:?}"))?;
    let non_storage_rt = sess
        .create_buffer(BufferDesc {
            label: "bad_rt".into(),
            byte_size: 256,
            usage: BufferUsage::VERTEX,
            memory: MemoryKind::DeviceLocal,
        })
        .map_err(|e| format!("create bad_rt: {e:?}"))?;
    let good_rt = sess
        .create_buffer(BufferDesc {
            label: "good_rt".into(),
            byte_size: 256,
            usage: BufferUsage::STORAGE,
            memory: MemoryKind::DeviceLocal,
        })
        .map_err(|e| format!("create good_rt: {e:?}"))?;

    // Self-aliasing vertex == target must fail BindingAlias without leaking encoder.
    let err = sess
        .render_from_buffer(
            QueueId(0),
            rpipe,
            dual,
            ByteSpan::whole(256),
            dual,
            &[],
            false,
            false,
        )
        .err()
        .ok_or_else(|| "self-alias must fail".to_string())?;
    assert_eq!(err.kind, GpuErrorKind::BindingAlias);
    assert_eq!(sess.tracker().stats().active_encoders, 0);

    // Out-of-bounds vertex_span must fail without leaking encoder.
    let err = sess
        .render_from_buffer(
            QueueId(0),
            rpipe,
            dual,
            ByteSpan::new(128, 256),
            good_rt,
            &[],
            false,
            false,
        )
        .err()
        .ok_or_else(|| "oob vertex span must fail".to_string())?;
    assert_eq!(err.kind, GpuErrorKind::Validation);
    assert_eq!(sess.tracker().stats().active_encoders, 0);

    // Render target lacking STORAGE must fail Validation without leaking encoder.
    let err = sess
        .render_from_buffer(
            QueueId(0),
            rpipe,
            dual,
            ByteSpan::whole(256),
            non_storage_rt,
            &[],
            false,
            false,
        )
        .err()
        .ok_or_else(|| "non-storage render target must fail".to_string())?;
    assert_eq!(err.kind, GpuErrorKind::Validation);
    assert_eq!(sess.tracker().stats().active_encoders, 0);

    // Driver failure cancels submission into retiring state (no premature host write until retired).
    fail_flag.store(true, Ordering::SeqCst);
    let err = sess
        .render_from_buffer(
            QueueId(0),
            rpipe,
            dual,
            ByteSpan::whole(256),
            good_rt,
            &[],
            false,
            true,
        )
        .err()
        .ok_or_else(|| "driver failure must propagate".to_string())?;
    assert_eq!(err.kind, GpuErrorKind::QueueFault);
    assert_eq!(sess.transfer_stats().renders, 0);
    assert_eq!(sess.tracker().stats().active_encoders, 0);
    let hw_err = sess
        .write_buffer(dual, 0, &[42u8; 16])
        .err()
        .ok_or_else(|| "host write before retiring fence completes must fail closed".to_string())?;
    assert_eq!(hw_err.kind, GpuErrorKind::InFlightHazard);
    Ok(())
}
