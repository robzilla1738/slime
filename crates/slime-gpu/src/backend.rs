//! Shared safe execution contract over interchangeable GPU backends.
//!
//! Pairs any [`GpuBackendDriver`] (Metal, Vulkan, D3D12, WebGPU, or explicit CPU
//! oracle) with [`GpuResourceTracker`] so buffer ownership, multi-queue fences,
//! indirect dispatch, async readback, timing queries, queue faults, device loss,
//! and explicit feature refusals behave identically across every backend.

use std::collections::BTreeMap;

use crate::capabilities::{
    resolve_feature_plan, FeatureFallback, FeaturePlan, FeatureRequest, GpuBackendKind,
    GpuDeviceInfo, GpuFeatureFlags,
};
use crate::error::{GpuError, GpuErrorKind};
use crate::exclusivity::GpuAccessMode;
use crate::resources::{
    BufferDesc, ByteSpan, DeviceBufferHandle, DeviceEpoch, DeviceRecoveryReport, FenceToken,
    GpuResourceTracker, QueueId, SubmissionBinding, SubmissionHandle, SubresourceSpan,
};

/// Explicit direct or GPU-indirect compute dispatch geometry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DispatchMode {
    /// Direct `[x, y, z]` workgroup counts.
    Direct([u32; 3]),
    /// Indirect dispatch reading `[x, y, z]` from a resident GPU argument buffer.
    Indirect {
        /// Buffer holding the three `u32` workgroup counts.
        args_buffer: DeviceBufferHandle,
        /// Byte offset into `args_buffer` (must be 4-byte aligned, >= 12 bytes available).
        offset: u64,
    },
}

/// Hardware GPU timestamp measurement returned by a completed submission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimingSample {
    /// Queue that executed the submission.
    pub queue: QueueId,
    /// Fence token identifying the measured submission.
    pub fence: FenceToken,
    /// Measured GPU execution duration in nanoseconds (`None` when timestamps unsupported).
    pub gpu_ns: Option<u64>,
}

/// Non-blocking handle for an in-flight asynchronous readback operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AsyncReadbackTicket {
    /// Ticket identifier assigned by the execution session.
    pub id: u64,
    /// Submission fence that must complete before bytes become visible.
    pub fence: FenceToken,
    /// Source buffer handle.
    pub buffer: DeviceBufferHandle,
    /// Source byte range.
    pub span: ByteSpan,
}

/// Driver-side outcome of compiling a backend shader pipeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledPipelineInfo {
    /// Backend-local pipeline identifier.
    pub pipeline_id: u32,
    /// Entry point symbol compiled by the driver.
    pub entry_name: String,
    /// Workgroup dimensions `[x, y, z]`.
    pub workgroup_size: [u32; 3],
}

/// Poll outcome for an asynchronous readback or fence query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AsyncPollStatus<T> {
    /// Work is still in flight on the device.
    Pending,
    /// Work finished cleanly with its payload.
    Ready(T),
}

/// Low-level interchangeable backend driver contract.
///
/// Implementations must NEVER silently fall back to CPU execution when a device
/// call fails, a shader is invalid, or a requested feature is unavailable.
pub trait GpuBackendDriver {
    /// Inspect hardware identity, driver version, limits, and native feature flags.
    fn device_info(&self) -> &GpuDeviceInfo;

    /// Allocate a physical device buffer identified by `driver_id`.
    fn alloc_buffer(&mut self, driver_id: u32, desc: &BufferDesc) -> Result<(), GpuError>;

    /// Notify the driver that caller released `driver_id` (deferred until retirement).
    fn release_buffer(&mut self, driver_id: u32) -> Result<(), GpuError>;

    /// Upload `data` into `driver_id` at byte `offset`.
    fn write_buffer(&mut self, driver_id: u32, offset: u64, data: &[u8]) -> Result<(), GpuError>;

    /// Read `len` bytes from `driver_id` at byte `offset` after GPU completion.
    fn read_buffer(&mut self, driver_id: u32, offset: u64, len: u64) -> Result<Vec<u8>, GpuError>;

    /// Compile a backend-native shader entry point (MSL, SPIR-V, HLSL, or WGSL).
    fn compile_pipeline(
        &mut self,
        pipeline_id: u32,
        entry_name: &str,
        workgroup_size: [u32; 3],
        shader_bytes: &[u8],
    ) -> Result<CompiledPipelineInfo, GpuError>;

    /// Submit one compute dispatch (direct or indirect) on `queue` waiting on `wait_fences`.
    #[allow(clippy::too_many_arguments)]
    fn submit_dispatch(
        &mut self,
        queue: QueueId,
        pipeline_id: u32,
        mode: DispatchMode,
        bindings: &[(u32, u64)],
        wait_fences: &[u64],
        record_timestamps: bool,
        async_mode: bool,
    ) -> Result<(u64, Option<u64>), GpuError>;

    /// Poll a previously submitted fence without blocking.
    fn poll_fence(&mut self, fence: u64) -> Result<AsyncPollStatus<Option<u64>>, GpuError>;

    /// Block until `fence` completes and return optional hardware timing (ns).
    fn wait_fence(&mut self, fence: u64) -> Result<Option<u64>, GpuError>;

    /// Attempt device recovery after a fault or device-lost event.
    fn recover_device(&mut self) -> Result<(), GpuError>;
}

/// Safe execution session combining [`GpuResourceTracker`] with any [`GpuBackendDriver`].
pub struct GpuExecutionSession<D: GpuBackendDriver> {
    driver: D,
    tracker: GpuResourceTracker,
    feature_plan: FeaturePlan,
    next_ticket_id: u64,
    next_pipeline_id: u32,
    pipelines: BTreeMap<u32, CompiledPipelineInfo>,
    driver_ids: BTreeMap<DeviceBufferHandle, u32>,
    pending_driver_releases: Vec<(DeviceBufferHandle, u32)>,
    next_driver_id: u32,
    pending_readbacks: BTreeMap<u64, (AsyncReadbackTicket, crate::resources::ReadbackHandle, u32)>,
    fence_driver_map: BTreeMap<(QueueId, u64), u64>,
    timings: Vec<TimingSample>,
    injected_queue_fault: Option<String>,
}

impl<D: GpuBackendDriver> GpuExecutionSession<D> {
    /// Validate `request` against `driver` and open a tracked execution session.
    pub fn new(driver: D, budget_bytes: u64, request: FeatureRequest) -> Result<Self, GpuError> {
        let feature_plan = resolve_feature_plan(driver.device_info(), request)?;
        Ok(Self {
            driver,
            tracker: GpuResourceTracker::new(budget_bytes),
            feature_plan,
            next_ticket_id: 1,
            next_pipeline_id: 1,
            pipelines: BTreeMap::new(),
            driver_ids: BTreeMap::new(),
            pending_driver_releases: Vec::new(),
            next_driver_id: 1,
            pending_readbacks: BTreeMap::new(),
            fence_driver_map: BTreeMap::new(),
            timings: Vec::new(),
            injected_queue_fault: None,
        })
    }

    /// Device identity and limits metadata for this session.
    pub fn device_info(&self) -> &GpuDeviceInfo {
        self.driver.device_info()
    }

    /// Resolved native features and explicit portable fallbacks.
    pub fn feature_plan(&self) -> &FeaturePlan {
        &self.feature_plan
    }

    /// Active device epoch tracked by [`GpuResourceTracker`].
    pub fn epoch(&self) -> DeviceEpoch {
        self.tracker.epoch()
    }

    /// Borrow underlying resource tracker for inspection.
    pub fn tracker(&self) -> &GpuResourceTracker {
        &self.tracker
    }

    /// Collected GPU timing samples from completed submissions.
    pub fn timings(&self) -> &[TimingSample] {
        &self.timings
    }

    /// Return backend kind for diagnostics and provenance records.
    pub fn backend(&self) -> GpuBackendKind {
        self.driver.device_info().backend
    }

    /// Compile and register a backend-native compute pipeline.
    pub fn compile_pipeline(
        &mut self,
        entry_name: &str,
        workgroup_size: [u32; 3],
        shader_bytes: &[u8],
    ) -> Result<u32, GpuError> {
        self.ensure_device_alive("compile_pipeline")?;
        let id = self.next_pipeline_id;
        self.next_pipeline_id = self.next_pipeline_id.checked_add(1).ok_or_else(|| {
            GpuError::new(GpuErrorKind::OutOfMemory, "pipeline id space exhausted")
        })?;
        let info = self
            .driver
            .compile_pipeline(id, entry_name, workgroup_size, shader_bytes)?;
        self.pipelines.insert(id, info);
        Ok(id)
    }

    /// Allocate a tracked buffer on the physical device.
    pub fn create_buffer(&mut self, desc: BufferDesc) -> Result<DeviceBufferHandle, GpuError> {
        if desc.byte_size > self.driver.device_info().limits.max_buffer_bytes {
            return Err(GpuError::with_context(
                GpuErrorKind::OutOfMemory,
                &desc.label,
                format!(
                    "buffer size {} exceeds device max_buffer_bytes {}",
                    desc.byte_size,
                    self.driver.device_info().limits.max_buffer_bytes
                ),
            ));
        }
        let handle = self.tracker.allocate_buffer(desc.clone())?;
        let driver_id = self.next_driver_id;
        self.next_driver_id = self.next_driver_id.checked_add(1).ok_or_else(|| {
            GpuError::new(GpuErrorKind::OutOfMemory, "driver buffer id space exhausted")
        })?;
        if let Err(err) = self.driver.alloc_buffer(driver_id, &desc) {
            let _ = self.tracker.release_buffer(handle);
            return Err(err);
        }
        self.driver_ids.insert(handle, driver_id);
        Ok(handle)
    }

    /// Upload bytes from CPU to a tracked buffer (enforcing `E_GPU_IN_FLIGHT` / `E_GPU_HOST_MAP`).
    pub fn write_buffer(
        &mut self,
        buffer: DeviceBufferHandle,
        offset: u64,
        data: &[u8],
    ) -> Result<(), GpuError> {
        let span = ByteSpan::new(offset, data.len() as u64);
        self.tracker.host_write(buffer, span)?;
        let driver_id = *self.driver_ids.get(&buffer).ok_or_else(|| {
            GpuError::new(GpuErrorKind::StaleHandle, "unknown driver buffer handle")
        })?;
        self.driver.write_buffer(driver_id, offset, data)
    }

    /// Mark caller release of `buffer` (physical free waits for active consumers).
    pub fn release_buffer(&mut self, buffer: DeviceBufferHandle) -> Result<bool, GpuError> {
        let freed_now = self.tracker.release_buffer(buffer)?;
        if let Some(driver_id) = self.driver_ids.remove(&buffer) {
            if freed_now {
                let _ = self.driver.release_buffer(driver_id);
            } else {
                self.pending_driver_releases.push((buffer, driver_id));
            }
        }
        Ok(freed_now)
    }

    fn ensure_device_alive(&self, context: &str) -> Result<(), GpuError> {
        if self.tracker.stats().device_lost {
            return Err(GpuError::with_context(
                GpuErrorKind::DeviceLost,
                context,
                format!("device epoch {} lost; call recover_device", self.epoch().0),
            ));
        }
        Ok(())
    }

    fn flush_deferred_releases(&mut self) {
        let mut still_retained = Vec::new();
        let pending = std::mem::take(&mut self.pending_driver_releases);
        for (handle, driver_id) in pending {
            if self.tracker.is_buffer_retained(handle) {
                still_retained.push((handle, driver_id));
            } else {
                let _ = self.driver.release_buffer(driver_id);
            }
        }
        self.pending_driver_releases = still_retained;
    }

    fn map_driver_queue(&self, queue: QueueId) -> Result<QueueId, GpuError> {
        let max_q = self.driver.device_info().limits.max_queues;
        if queue.0 < max_q {
            return Ok(queue);
        }
        if self.feature_plan.fallbacks.iter().any(|(f, _, fb)| {
            *f == GpuFeatureFlags::MULTI_QUEUE && *fb == FeatureFallback::SingleQueueFifo
        }) {
            return Ok(QueueId(0));
        }
        Err(GpuError::with_context(
            GpuErrorKind::Unsupported,
            self.driver.device_info().device_name.clone(),
            format!("queue {} exceeds device max_queues {max_q}", queue.0),
        ))
    }

    /// Inject a deterministic queue fault for testing error propagation and recovery.
    pub fn inject_queue_fault(&mut self, reason: impl Into<String>) {
        self.injected_queue_fault = Some(reason.into());
    }

    /// Submit a tracked direct or indirect compute dispatch with optional timestamps.
    #[allow(clippy::too_many_arguments)]
    pub fn dispatch(
        &mut self,
        queue: QueueId,
        pipeline_id: u32,
        mode: DispatchMode,
        bindings: &[SubmissionBinding],
        wait_fences: &[FenceToken],
        record_timestamps: bool,
        async_mode: bool,
    ) -> Result<SubmissionHandle, GpuError> {
        self.ensure_device_alive("dispatch")?;
        if let Some(reason) = self.injected_queue_fault.take() {
            return Err(GpuError::with_context(
                GpuErrorKind::QueueFault,
                self.driver.device_info().device_name.clone(),
                reason,
            ));
        }
        let driver_queue = self.map_driver_queue(queue)?;
        let info = self.pipelines.get(&pipeline_id).cloned().ok_or_else(|| {
            GpuError::new(
                GpuErrorKind::ShaderInvalid,
                format!("unknown pipeline id {pipeline_id}"),
            )
        })?;
        if let DispatchMode::Indirect { .. } = mode {
            if !self
                .driver
                .device_info()
                .features
                .contains(GpuFeatureFlags::INDIRECT_DISPATCH)
            {
                return Err(GpuError::with_context(
                    GpuErrorKind::Unsupported,
                    &info.entry_name,
                    "indirect dispatch requested on device lacking `indirect_dispatch`",
                ));
            }
        }
        if record_timestamps
            && !self
                .driver
                .device_info()
                .features
                .contains(GpuFeatureFlags::TIMESTAMP_QUERY)
        {
            return Err(GpuError::with_context(
                GpuErrorKind::Unsupported,
                &info.entry_name,
                "timestamp query requested on device lacking `timestamp_query`",
            ));
        }

        let mut all_bindings = bindings.to_vec();
        let driver_mode = match mode {
            DispatchMode::Direct(g) => DispatchMode::Direct(g),
            DispatchMode::Indirect { args_buffer, offset } => {
                if offset % 4 != 0 {
                    return Err(GpuError::new(
                        GpuErrorKind::Validation,
                        "indirect dispatch buffer offset must be 4-byte aligned",
                    ));
                }
                all_bindings.push(SubmissionBinding {
                    buffer: args_buffer,
                    span: SubresourceSpan::Bytes(ByteSpan::new(offset, 12)),
                    group: u32::MAX,
                    binding: u32::MAX,
                    access: GpuAccessMode::Read,
                });
                let args_driver_id = *self.driver_ids.get(&args_buffer).ok_or_else(|| {
                    GpuError::new(GpuErrorKind::StaleHandle, "unknown indirect args buffer")
                })?;
                let mut stub = args_buffer;
                stub.id = args_driver_id;
                DispatchMode::Indirect {
                    args_buffer: stub,
                    offset,
                }
            }
        };

        let enc = self.tracker.begin_encoder(queue)?;
        self.tracker
            .encode_dispatch(enc, &info.entry_name, &all_bindings)?;
        let report = match self.tracker.submit(enc, wait_fences) {
            Ok(r) => r,
            Err(err) => {
                let _ = self.tracker.cancel_encoder(enc);
                return Err(err);
            }
        };

        let mut driver_bindings = Vec::with_capacity(bindings.len());
        for b in bindings {
            let did = *self.driver_ids.get(&b.buffer).ok_or_else(|| {
                GpuError::new(GpuErrorKind::StaleHandle, "unknown driver buffer handle")
            })?;
            let off = match b.span {
                SubresourceSpan::Bytes(s) => s.offset,
                _ => 0,
            };
            driver_bindings.push((did, off));
        }
        let mut driver_waits = Vec::with_capacity(wait_fences.len());
        for wf in wait_fences {
            if let Some(&df) = self.fence_driver_map.get(&(wf.queue, wf.value)) {
                driver_waits.push(df);
            }
        }

        let (driver_fence, immediate_ns) = match self.driver.submit_dispatch(
            driver_queue,
            pipeline_id,
            driver_mode,
            &driver_bindings,
            &driver_waits,
            record_timestamps,
            async_mode,
        ) {
            Ok(res) => res,
            Err(err) => {
                let _ = self.tracker.cancel_submission(report.submission);
                self.flush_deferred_releases();
                return Err(err);
            }
        };

        self.fence_driver_map.insert(
            (report.submission.fence.queue, report.submission.fence.value),
            driver_fence,
        );
        if !async_mode {
            self.tracker
                .complete_fence_token(report.submission.fence)?;
            self.flush_deferred_releases();
            self.timings.push(TimingSample {
                queue,
                fence: report.submission.fence,
                gpu_ns: immediate_ns,
            });
        }
        Ok(report.submission)
    }

    /// Begin an asynchronous readback tied to a live submission.
    pub fn begin_async_readback(
        &mut self,
        submission: SubmissionHandle,
        buffer: DeviceBufferHandle,
        span: ByteSpan,
    ) -> Result<AsyncReadbackTicket, GpuError> {
        let rb = self
            .tracker
            .begin_readback(submission, buffer, span)?;
        let did = *self.driver_ids.get(&buffer).ok_or_else(|| {
            GpuError::new(GpuErrorKind::StaleHandle, "unknown driver buffer handle")
        })?;
        let id = self.next_ticket_id;
        self.next_ticket_id = self.next_ticket_id.checked_add(1).ok_or_else(|| {
            GpuError::new(GpuErrorKind::OutOfMemory, "readback ticket space exhausted")
        })?;
        let ticket = AsyncReadbackTicket {
            id,
            fence: submission.fence,
            buffer,
            span,
        };
        self.pending_readbacks.insert(id, (ticket, rb, did));
        Ok(ticket)
    }

    /// Poll an asynchronous readback without blocking.
    pub fn poll_readback(
        &mut self,
        ticket: AsyncReadbackTicket,
    ) -> Result<AsyncPollStatus<Vec<u8>>, GpuError> {
        self.ensure_device_alive("poll_readback")?;
        let Some(&(stored_ticket, _, did)) = self.pending_readbacks.get(&ticket.id) else {
            return Err(GpuError::new(
                GpuErrorKind::StaleHandle,
                "readback ticket already consumed or unknown",
            ));
        };
        if stored_ticket != ticket {
            return Err(GpuError::new(
                GpuErrorKind::StaleHandle,
                "readback ticket does not match active readback registration",
            ));
        }
        if let Some(&df) = self
            .fence_driver_map
            .get(&(ticket.fence.queue, ticket.fence.value))
        {
            match self.driver.poll_fence(df)? {
                AsyncPollStatus::Pending => return Ok(AsyncPollStatus::Pending),
                AsyncPollStatus::Ready(gpu_ns) => {
                    let _ = self.tracker.complete_fence_token(ticket.fence);
                    self.timings.push(TimingSample {
                        queue: ticket.fence.queue,
                        fence: ticket.fence,
                        gpu_ns,
                    });
                }
            }
        }
        let (_, rb, _) = self.pending_readbacks.remove(&ticket.id).ok_or_else(|| {
            GpuError::new(GpuErrorKind::StaleHandle, "readback ticket vanished")
        })?;
        self.tracker.finish_readback(rb)?;
        let bytes = self
            .driver
            .read_buffer(did, ticket.span.offset, ticket.span.len)?;
        self.flush_deferred_releases();
        Ok(AsyncPollStatus::Ready(bytes))
    }

    /// Wait synchronously for `ticket` to complete and return its bytes.
    pub fn wait_readback(&mut self, ticket: AsyncReadbackTicket) -> Result<Vec<u8>, GpuError> {
        self.ensure_device_alive("wait_readback")?;
        let Some(&(stored_ticket, _, did)) = self.pending_readbacks.get(&ticket.id) else {
            return Err(GpuError::new(
                GpuErrorKind::StaleHandle,
                "readback ticket already consumed or unknown",
            ));
        };
        if stored_ticket != ticket {
            return Err(GpuError::new(
                GpuErrorKind::StaleHandle,
                "readback ticket does not match active readback registration",
            ));
        }
        let (_, rb, _) = self.pending_readbacks.remove(&ticket.id).ok_or_else(|| {
            GpuError::new(GpuErrorKind::StaleHandle, "readback ticket vanished")
        })?;
        if let Some(&df) = self
            .fence_driver_map
            .get(&(ticket.fence.queue, ticket.fence.value))
        {
            let gpu_ns = self.driver.wait_fence(df)?;
            let _ = self.tracker.complete_fence_token(ticket.fence);
            self.timings.push(TimingSample {
                queue: ticket.fence.queue,
                fence: ticket.fence,
                gpu_ns,
            });
        }
        self.tracker.finish_readback(rb)?;
        let bytes = self
            .driver
            .read_buffer(did, ticket.span.offset, ticket.span.len)?;
        self.flush_deferred_releases();
        Ok(bytes)
    }

    /// Mark the active device epoch as lost.
    pub fn mark_device_lost(&mut self, reason: impl Into<String>) {
        let _ = self.tracker.mark_device_lost(reason);
    }

    /// Recover the driver and advance the resource tracker to a fresh epoch.
    pub fn recover_device(&mut self) -> Result<DeviceRecoveryReport, GpuError> {
        self.driver.recover_device()?;
        self.pending_readbacks.clear();
        self.fence_driver_map.clear();
        self.pipelines.clear();
        self.driver_ids.clear();
        self.pending_driver_releases.clear();
        self.tracker.recover_device()
    }
}
