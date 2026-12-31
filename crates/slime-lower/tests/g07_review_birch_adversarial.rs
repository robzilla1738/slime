//! Blind adversarial review tests for PR #516 (G07 graph capture & telemetry).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use slime_gpu::{
    AsyncPollStatus, BufferDesc, BufferUsage, ByteSpan, CompiledPipelineInfo, DispatchMode,
    FeatureRequest, GpuBackendDriver, GpuBackendKind, GpuDeviceClass, GpuDeviceInfo,
    GpuDeviceLimits, GpuError, GpuErrorKind, GpuExecutionSession, GpuFeatureFlags, MemoryKind,
    QueueId, TransferKind,
};
use slime_lower::compute_graph::{compile_pipeline_from_source, lower_explicit_pipeline};
use slime_lower::{compile_source, lower_to_mir};
use slime_mir::graph::{
    plan_execution, BufferDecl, BufferHandle, BufferId, BufferLayoutKind, BufferLifetime,
    BufferShape, ComputeGraph, EdgeAccess, ExecutionLimits, GraphNode, GraphOp, NodeId,
    NumericPolicy, OrderingPolicy, PlanOptions, PurityContract, StepBoundary, StepId, TrapPolicy,
};
use slime_mir::{Span, Type};
use slime_vm::compute_graph::GraphBufferData;
use slime_vm::compute_graph_plan::{execute_planned_graph, ResidentLoopSession};
use slime_vm::Value;

fn sp(s: u32, e: u32) -> Span {
    Span::new(0, s, e)
}

fn find_fn(mir: &slime_mir::Module, name: &str) -> slime_mir::FuncId {
    mir.functions
        .iter()
        .find(|f| f.name == name)
        .unwrap_or_else(|| panic!("missing fn `{name}`"))
        .id
}

fn make_buf_cap(
    g: &mut ComputeGraph,
    name: &str,
    ty: Type,
    shape: BufferShape,
    lt: BufferLifetime,
    byte_capacity: Option<u64>,
) -> BufferHandle {
    let id = g.add_buffer(BufferDecl {
        id: BufferId(0),
        name: name.into(),
        elem_ty: ty,
        shape,
        layout: BufferLayoutKind::Std430,
        lifetime: lt,
        byte_capacity,
        span: sp(1, 5),
    });
    BufferHandle::new(id, 0)
}

fn make_map_node(
    name: &str,
    step: u32,
    kernel: slime_mir::FuncId,
    input: BufferHandle,
    output: BufferHandle,
    shape: BufferShape,
) -> GraphNode {
    GraphNode {
        id: NodeId(0),
        name: name.into(),
        step: StepId(step),
        op: GraphOp::Map {
            kernel,
            input,
            uniforms: Vec::new(),
        },
        inputs: vec![EdgeAccess::read(input, sp(1, 5))],
        outputs: vec![EdgeAccess::write(output, sp(1, 5))],
        after: Vec::new(),
        shape,
        layout: BufferLayoutKind::Std430,
        numeric: NumericPolicy::default(),
        ordering: OrderingPolicy::Elementwise,
        traps: TrapPolicy::default(),
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Transient,
        span: sp(1, 5),
    }
}

type CopyCall = (QueueId, TransferKind, u32, u64, u32, u64, u64);

struct CopySpyDriver {
    info: GpuDeviceInfo,
    buffers: BTreeMap<u32, Vec<u8>>,
    next_fence: u64,
    copies: Arc<Mutex<Vec<CopyCall>>>,
    support_copy: bool,
}

impl CopySpyDriver {
    fn new(
        support_copy: bool,
        features: GpuFeatureFlags,
        copies: Arc<Mutex<Vec<CopyCall>>>,
    ) -> Self {
        Self {
            info: GpuDeviceInfo {
                backend: GpuBackendKind::Vulkan,
                device_name: "copy-spy".into(),
                vendor: "test".into(),
                vendor_id: 0,
                device_id: 0,
                architecture: "spy".into(),
                driver_version: "1.0".into(),
                device_class: GpuDeviceClass::SoftwareCpu,
                limits: GpuDeviceLimits::default(),
                features,
            },
            buffers: BTreeMap::new(),
            next_fence: 1,
            copies,
            support_copy,
        }
    }
}

impl GpuBackendDriver for CopySpyDriver {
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
            .ok_or_else(|| GpuError::new(GpuErrorKind::StaleHandle, "missing"))?;
        let s = offset as usize;
        buf[s..s + data.len()].copy_from_slice(data);
        Ok(())
    }

    fn read_buffer(&mut self, driver_id: u32, offset: u64, len: u64) -> Result<Vec<u8>, GpuError> {
        let buf = self
            .buffers
            .get(&driver_id)
            .ok_or_else(|| GpuError::new(GpuErrorKind::StaleHandle, "missing"))?;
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

    fn submit_copy(
        &mut self,
        queue: QueueId,
        kind: TransferKind,
        src_driver_id: u32,
        src_offset: u64,
        dst_driver_id: u32,
        dst_offset: u64,
        len: u64,
        _wait_fences: &[u64],
        _record_timestamps: bool,
        _async_mode: bool,
    ) -> Result<(u64, Option<u64>), GpuError> {
        if !self.support_copy {
            return Err(GpuError::new(
                GpuErrorKind::Unsupported,
                "copy unsupported in spy driver",
            ));
        }
        self.copies
            .lock()
            .expect("copy spy lock")
            .push((queue, kind, src_driver_id, src_offset, dst_driver_id, dst_offset, len));
        let src_bytes = self
            .buffers
            .get(&src_driver_id)
            .ok_or_else(|| GpuError::new(GpuErrorKind::StaleHandle, "missing src"))?[
            src_offset as usize..(src_offset + len) as usize
        ]
            .to_vec();
        let dst_buf = self
            .buffers
            .get_mut(&dst_driver_id)
            .ok_or_else(|| GpuError::new(GpuErrorKind::StaleHandle, "missing dst"))?;
        dst_buf[dst_offset as usize..(dst_offset + len) as usize].copy_from_slice(&src_bytes);
        let f = self.next_fence;
        self.next_fence += 1;
        Ok((f, Some(250)))
    }

    fn poll_fence(&mut self, _fence: u64) -> Result<AsyncPollStatus<Option<u64>>, GpuError> {
        Ok(AsyncPollStatus::Ready(Some(250)))
    }

    fn wait_fence(&mut self, _fence: u64) -> Result<Option<u64>, GpuError> {
        Ok(Some(250))
    }

    fn recover_device(&mut self) -> Result<(), GpuError> {
        self.buffers.clear();
        Ok(())
    }
}

#[test]
fn plan_memory_aligns_unfused_transient_bytes_and_handles_zero_alignment() {
    let src = r#"
@cpu_gpu
pub fn bump(x: i32) -> i32 {
    x + 1i32
}
"#;
    let (hir, check) = compile_source(src).expect("compile");
    let mir = lower_to_mir("align_test", &hir, &check).expect("mir");
    let bump = find_fn(&mir, "bump");

    let build_graph = || {
        let mut g = ComputeGraph::new("odd_align");
        let shape = BufferShape::Dense1D(1);
        let input = make_buf_cap(&mut g, "in", Type::I32, shape.clone(), BufferLifetime::Input, Some(4));
        let t1 = make_buf_cap(&mut g, "t1", Type::I32, shape.clone(), BufferLifetime::Transient, Some(5));
        let t2 = make_buf_cap(&mut g, "t2", Type::I32, shape.clone(), BufferLifetime::Transient, Some(13));
        let t3 = make_buf_cap(&mut g, "t3", Type::I32, shape.clone(), BufferLifetime::Transient, Some(257));
        let out = make_buf_cap(&mut g, "out", Type::I32, shape.clone(), BufferLifetime::Output, Some(4));
        g.mark_input(input);
        g.mark_output(out);
        let n1 = g.add_node(make_map_node("m1", 0, bump, input, t1, shape.clone()));
        let n2 = g.add_node(make_map_node("m2", 0, bump, t1, t2, shape.clone()));
        let n3 = g.add_node(make_map_node("m3", 0, bump, t2, t3, shape.clone()));
        let _n4 = g.add_node(make_map_node("m4", 0, bump, t3, out, shape));
        g.step_boundaries.push(StepBoundary {
            from_step: StepId(0),
            to_step: StepId(1),
            carried: Vec::new(),
            span: sp(1, 5),
        });
        let _ = (n1, n2, n3);
        g
    };

    let g = build_graph();
    let opts_256 = PlanOptions {
        enable_fusion: false,
        buffer_alignment: 256,
        ..PlanOptions::default()
    };
    let plan_256 = plan_execution(&g, &mir, &ExecutionLimits::default(), &opts_256)
        .expect("plan 256");
    assert_eq!(
        plan_256.scratch.unfused_transient_bytes,
        256 + 256 + 512,
        "odd sizes 1, 13, 257 must round up to 256, 256, 512"
    );
    assert!(plan_256.scratch.reused_only_peak_bytes <= plan_256.scratch.unfused_transient_bytes);
    assert!(plan_256.scratch.fused_peak_bytes <= plan_256.scratch.reused_only_peak_bytes);
    assert_eq!(plan_256.scratch.reused_only_peak_bytes, 512 + 256);

    let opts_0 = PlanOptions {
        enable_fusion: false,
        buffer_alignment: 0,
        ..PlanOptions::default()
    };
    let plan_0 = plan_execution(&g, &mir, &ExecutionLimits::default(), &opts_0)
        .expect("plan 0 must not divide by zero");
    assert_eq!(plan_0.scratch.unfused_transient_bytes, 5 + 13 + 257);
    assert!(plan_0.scratch.reused_only_peak_bytes <= plan_0.scratch.unfused_transient_bytes);
    assert!(plan_0.scratch.fused_peak_bytes <= plan_0.scratch.reused_only_peak_bytes);
}

#[test]
fn copy_buffer_telemetry_and_fail_closed_controls() {
    let features = GpuFeatureFlags::TIMESTAMP_QUERY.union(GpuFeatureFlags::MULTI_QUEUE);
    let copies_log = Arc::new(Mutex::new(Vec::new()));
    let mut sess = GpuExecutionSession::new(
        CopySpyDriver::new(true, features, Arc::clone(&copies_log)),
        1024 * 1024,
        FeatureRequest::default(),
    )
    .expect("session");
    let q = QueueId(0);
    let upload = sess
        .create_buffer(BufferDesc {
            label: "upload".into(),
            byte_size: 64,
            usage: BufferUsage::COPY_SRC.union(BufferUsage::COPY_DST),
            memory: MemoryKind::StagingUpload,
        })
        .expect("upload");
    let dev_a = sess
        .create_buffer(BufferDesc {
            label: "dev_a".into(),
            byte_size: 64,
            usage: BufferUsage::COPY_SRC
                .union(BufferUsage::COPY_DST)
                .union(BufferUsage::STORAGE),
            memory: MemoryKind::DeviceLocal,
        })
        .expect("dev_a");
    let dev_b = sess
        .create_buffer(BufferDesc {
            label: "dev_b".into(),
            byte_size: 64,
            usage: BufferUsage::COPY_SRC
                .union(BufferUsage::COPY_DST)
                .union(BufferUsage::STORAGE),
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
    let no_src = sess
        .create_buffer(BufferDesc {
            label: "no_src".into(),
            byte_size: 64,
            usage: BufferUsage::COPY_DST,
            memory: MemoryKind::DeviceLocal,
        })
        .expect("no_src");

    // 1. Overlapping self-copy must fail closed with zero bytes charged.
    let err = sess
        .copy_buffer(
            q,
            dev_a,
            ByteSpan::new(0, 32),
            dev_a,
            ByteSpan::new(16, 32),
            &[],
            false,
            false,
        )
        .expect_err("overlap must fail");
    assert_eq!(err.kind, GpuErrorKind::BindingAlias);

    // 2. Out-of-bounds offset + len overflow must fail closed.
    assert!(sess
        .copy_buffer(
            q,
            dev_a,
            ByteSpan::new(u64::MAX - 4, 8),
            dev_b,
            ByteSpan::new(0, 8),
            &[],
            false,
            false,
        )
        .is_err());

    // 3. Mismatched lengths must fail closed.
    assert!(sess
        .copy_buffer(
            q,
            dev_a,
            ByteSpan::new(0, 16),
            dev_b,
            ByteSpan::new(0, 8),
            &[],
            false,
            false,
        )
        .is_err());

    // 4. Missing COPY_SRC / COPY_DST must fail closed.
    assert!(sess
        .copy_buffer(
            q,
            no_src,
            ByteSpan::new(0, 16),
            dev_b,
            ByteSpan::new(0, 16),
            &[],
            false,
            false,
        )
        .is_err());
    assert!(sess
        .copy_buffer(
            q,
            dev_a,
            ByteSpan::new(0, 16),
            upload,
            ByteSpan::new(0, 16),
            &[],
            false,
            false,
        )
        .is_ok(), "upload has COPY_DST");
    // Reset counters via fresh readback/device check: track delta instead.
    let t0 = sess.transfer_stats();
    assert_eq!(t0.bytes_uploaded, 0);
    assert_eq!(t0.bytes_readback, 0);
    assert_eq!(t0.bytes_device_copied, 16, "DeviceLocal -> StagingUpload falls through to DeviceCopy");

    // 5. Missing COPY_DST check using a COPY_SRC-only buffer.
    let src_only = sess
        .create_buffer(BufferDesc {
            label: "src_only".into(),
            byte_size: 64,
            usage: BufferUsage::COPY_SRC,
            memory: MemoryKind::DeviceLocal,
        })
        .expect("src_only");
    assert!(sess
        .copy_buffer(
            q,
            dev_a,
            ByteSpan::new(0, 16),
            src_only,
            ByteSpan::new(0, 16),
            &[],
            false,
            false,
        )
        .is_err());

    // 6. Released handle must fail closed without charging bytes.
    let temp = sess
        .create_buffer(BufferDesc {
            label: "temp".into(),
            byte_size: 32,
            usage: BufferUsage::COPY_SRC.union(BufferUsage::COPY_DST),
            memory: MemoryKind::DeviceLocal,
        })
        .expect("temp");
    sess.release_buffer(temp).expect("release");
    let err = sess
        .copy_buffer(
            q,
            temp,
            ByteSpan::new(0, 16),
            dev_b,
            ByteSpan::new(0, 16),
            &[],
            false,
            false,
        )
        .expect_err("stale must fail");
    assert_eq!(err.kind, GpuErrorKind::StaleHandle);

    // 7. Zero-byte copy must charge zero bytes.
    let before_zero = sess.transfer_stats();
    sess.copy_buffer(
        q,
        upload,
        ByteSpan::new(64, 0),
        dev_a,
        ByteSpan::new(0, 0),
        &[],
        false,
        false,
    )
    .expect("zero-byte copy at end boundary");
    assert_eq!(sess.transfer_stats().bytes_uploaded, before_zero.bytes_uploaded);

    // 8. Real Upload -> non-overlapping self DeviceCopy -> DeviceCopy -> Readback.
    let payload: Vec<u8> = (0u8..32).collect();
    sess.write_buffer(upload, 0, &payload).expect("write upload");
    let before = sess.transfer_stats();
    sess.copy_buffer(
        q,
        upload,
        ByteSpan::new(0, 32),
        dev_a,
        ByteSpan::new(0, 32),
        &[],
        true,
        false,
    )
    .expect("upload copy");
    sess.copy_buffer(
        q,
        dev_a,
        ByteSpan::new(0, 16),
        dev_a,
        ByteSpan::new(32, 16),
        &[],
        false,
        false,
    )
    .expect("self non-overlap copy");
    sess.copy_buffer(
        q,
        dev_a,
        ByteSpan::new(32, 16),
        dev_b,
        ByteSpan::new(8, 16),
        &[],
        false,
        false,
    )
    .expect("dev->dev copy");
    let rb_sub = sess
        .copy_buffer(
            q,
            dev_b,
            ByteSpan::new(8, 16),
            readback,
            ByteSpan::new(0, 16),
            &[],
            false,
            true,
        )
        .expect("async readback copy");
    let after = sess.transfer_stats();
    assert_eq!(after.bytes_uploaded - before.bytes_uploaded, 32);
    assert_eq!(after.bytes_device_copied - before.bytes_device_copied, 32);
    assert_eq!(after.bytes_readback - before.bytes_readback, 16);
    let ticket = sess
        .begin_async_readback(rb_sub, readback, ByteSpan::new(0, 16))
        .expect("begin readback");
    let got = sess.wait_readback(ticket).expect("wait readback");
    assert_eq!(got, &payload[..16]);

    // 9. Unsupported driver must leave telemetry unchanged and tracker clean.
    let unsup_copies = Arc::new(Mutex::new(Vec::new()));
    let mut unsup = GpuExecutionSession::new(
        CopySpyDriver::new(false, features, Arc::clone(&unsup_copies)),
        1024 * 1024,
        FeatureRequest::default(),
    )
    .expect("unsup session");
    let ua = unsup
        .create_buffer(BufferDesc {
            label: "ua".into(),
            byte_size: 32,
            usage: BufferUsage::COPY_SRC,
            memory: MemoryKind::StagingUpload,
        })
        .expect("ua");
    let ub = unsup
        .create_buffer(BufferDesc {
            label: "ub".into(),
            byte_size: 32,
            usage: BufferUsage::COPY_DST,
            memory: MemoryKind::DeviceLocal,
        })
        .expect("ub");
    let err = unsup
        .copy_buffer(
            q,
            ua,
            ByteSpan::new(0, 16),
            ub,
            ByteSpan::new(0, 16),
            &[],
            false,
            false,
        )
        .expect_err("unsupported driver must fail");
    assert_eq!(err.kind, GpuErrorKind::Unsupported);
    let ut = unsup.transfer_stats();
    assert_eq!(ut.bytes_uploaded, 0);
    assert_eq!(ut.bytes_readback, 0);
    assert_eq!(ut.bytes_device_copied, 0);
    assert_eq!(unsup_copies.lock().expect("copy spy lock").len(), 0);
    // Ensure cancelled submission didn't strand deferred release or access conflict.
    unsup.release_buffer(ua).expect("ua must release cleanly");
    unsup.release_buffer(ub).expect("ub must release cleanly");

    // 10. Timestamp query without TIMESTAMP_QUERY feature must fail closed.
    let no_ts_copies = Arc::new(Mutex::new(Vec::new()));
    let mut no_ts = GpuExecutionSession::new(
        CopySpyDriver::new(true, GpuFeatureFlags::NONE, Arc::clone(&no_ts_copies)),
        1024 * 1024,
        FeatureRequest::default(),
    )
    .expect("no_ts");
    let na = no_ts
        .create_buffer(BufferDesc {
            label: "na".into(),
            byte_size: 32,
            usage: BufferUsage::COPY_SRC,
            memory: MemoryKind::StagingUpload,
        })
        .expect("na");
    let nb = no_ts
        .create_buffer(BufferDesc {
            label: "nb".into(),
            byte_size: 32,
            usage: BufferUsage::COPY_DST,
            memory: MemoryKind::DeviceLocal,
        })
        .expect("nb");
    assert_eq!(
        no_ts
            .copy_buffer(
                q,
                na,
                ByteSpan::new(0, 16),
                nb,
                ByteSpan::new(0, 16),
                &[],
                true,
                false,
            )
            .expect_err("no timestamp feature")
            .kind,
        GpuErrorKind::Unsupported
    );
    assert_eq!(no_ts.transfer_stats().bytes_uploaded, 0);
}

#[test]
fn ordinary_graph_capture_controls_and_helper_soundness() {
    let src = r#"
@cpu_gpu
pub fn inc(x: f32) -> f32 {
    x + 1.0f32
}

@cpu_gpu
pub fn add2(a: f32, b: f32) -> f32 {
    a + b
}

@cpu_gpu
pub fn scale(x: f32, k: f32) -> f32 {
    x * k
}

pub fn clean_helper(xs: f32) -> f32 {
    let t = inc(xs);
    scale(t, 2.0f32)
}

pub fn chained_pipeline(a: f32, b: f32) -> f32 {
    let h = clean_helper(a);
    add2(h, inc(b))
}

pub fn rec_helper(x: f32) -> f32 {
    rec_helper(x)
}

pub fn bad_uniform_first(x: f32) -> f32 {
    scale(2.0f32, x)
}

pub fn side_effect_helper(x: f32) -> f32 {
    assert x > 0.0f32;
    inc(x)
}

pub fn calls_side_effect_helper(x: f32) -> f32 {
    side_effect_helper(x)
}

pub fn branching_helper(x: f32) -> f32 {
    if x > 0.0f32 {
        inc(x)
    } else {
        x
    }
}

pub fn calls_branching_helper(x: f32) -> f32 {
    branching_helper(x)
}
"#;
    let compiled = compile_pipeline_from_source(
        "ordinary_capture",
        src,
        "chained_pipeline",
        &BTreeMap::new(),
    )
    .expect("chained_pipeline compiles");
    assert_eq!(compiled.graph.nodes.len(), 4, "inc + scale + inc + add2");

    let (hir, check) = compile_source(src).expect("compile");
    let mir = lower_to_mir("ordinary_capture", &hir, &check).expect("mir");

    // Recursive helper must terminate cleanly without capturing bogus nodes.
    let g_rec = lower_explicit_pipeline("rec", &hir, &mir, "rec_helper").expect("rec");
    assert_eq!(g_rec.nodes.len(), 0, "recursive helper must not lower nodes");

    // Uniform literal before buffer must not be captured.
    let g_bad_u =
        lower_explicit_pipeline("bad_u", &hir, &mir, "bad_uniform_first").expect("bad_u");
    assert_eq!(g_bad_u.nodes.len(), 0, "uniform before buffer must not lower");

    // Helper containing `if` must not silently drop the branch.
    let g_br = lower_explicit_pipeline("br", &hir, &mir, "calls_branching_helper").expect("br");
    assert_eq!(
        g_br.nodes.len(),
        0,
        "helper with `if` must not silently drop control flow"
    );

    // Helper containing an assert MUST NOT silently drop the assertion and inline `inc(x)`.
    let g_se = lower_explicit_pipeline("se", &hir, &mir, "calls_side_effect_helper").expect("se");
    assert_eq!(
        g_se.nodes.len(),
        0,
        "helper with `assert` must not silently drop assertion and emit pure Map node"
    );
}

#[test]
fn transfer_metrics_and_live_bytes_reflect_actual_copies_and_resident_state() {
    let src = r#"
@cpu_gpu
pub fn step_add(x: f32) -> f32 {
    x + 1.0f32
}

@cpu_gpu
pub fn vert_pass(v: f32) -> f32 {
    v
}

@cpu_gpu
pub fn frag_pass(v: f32) -> f32 {
    v
}
"#;
    let (hir, check) = compile_source(src).expect("compile");
    let mir = lower_to_mir("telemetry", &hir, &check).expect("mir");
    let step_add = find_fn(&mir, "step_add");
    let vert_pass = find_fn(&mir, "vert_pass");
    let frag_pass = find_fn(&mir, "frag_pass");

    // 1. Step boundary with src != dst charges exact device_copy_bytes (10 * 4 = 40 B).
    let mut g = ComputeGraph::new("sb_copy");
    let shape = BufferShape::Dense1D(10);
    let input = make_buf_cap(&mut g, "in", Type::F32, shape.clone(), BufferLifetime::Input, None);
    let mid = make_buf_cap(&mut g, "mid", Type::F32, shape.clone(), BufferLifetime::Persistent, None);
    let mid_s1 = BufferHandle::new(mid.id, 1);
    let out = make_buf_cap(&mut g, "out", Type::F32, shape.clone(), BufferLifetime::Output, None);
    g.mark_input(input);
    g.mark_output(out);
    g.add_node(make_map_node("n0", 0, step_add, input, mid, shape.clone()));
    g.step_boundaries.push(StepBoundary {
        from_step: StepId(0),
        to_step: StepId(1),
        carried: vec![(mid, mid_s1)],
        span: sp(1, 5),
    });
    g.add_node(make_map_node("n1", 1, step_add, mid_s1, out, shape.clone()));

    let plan = plan_execution(&g, &mir, &ExecutionLimits::default(), &PlanOptions::default())
        .expect("plan sb_copy");
    let mut inputs = BTreeMap::new();
    inputs.insert(
        input,
        GraphBufferData {
            shape: shape.clone(),
            values: (0..10).map(|i| Value::F32(i as f32)).collect(),
        },
    );
    let res = execute_planned_graph(&g, &mir, &plan, inputs).expect("exec sb_copy");
    assert_eq!(res.metrics.device_copy_bytes, 40);
    assert_eq!(res.metrics.host_copy_bytes, 0);
    assert_eq!(res.metrics.implicit_full_readback_bytes, 0);

    // 2. Direct resident compute -> render loop reports 0 copies/readbacks and non-zero live_bytes.
    let mut gr = ComputeGraph::new("resident");
    let rin = make_buf_cap(&mut gr, "rin", Type::F32, shape.clone(), BufferLifetime::Input, None);
    let verts = make_buf_cap(&mut gr, "verts", Type::F32, shape.clone(), BufferLifetime::Transient, None);
    let frame = make_buf_cap(
        &mut gr,
        "frame",
        Type::F32,
        BufferShape::RenderTarget { width: 4, height: 2 },
        BufferLifetime::Output,
        None,
    );
    gr.mark_input(rin);
    gr.mark_output(frame);
    gr.add_node(make_map_node("gen_v", 0, step_add, rin, verts, shape.clone()));
    gr.add_node(GraphNode {
        id: NodeId(0),
        name: "draw".into(),
        step: StepId(0),
        op: GraphOp::RenderConsumer {
            vertex: vert_pass,
            fragment: frag_pass,
            vertices: verts,
            uniforms: Vec::new(),
            width: 4,
            height: 2,
        },
        inputs: vec![EdgeAccess::read(verts, sp(1, 5))],
        outputs: vec![EdgeAccess::write(frame, sp(1, 5))],
        after: Vec::new(),
        shape: BufferShape::RenderTarget { width: 4, height: 2 },
        layout: BufferLayoutKind::Std430,
        numeric: NumericPolicy::default(),
        ordering: OrderingPolicy::Deterministic,
        traps: TrapPolicy::default(),
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Output,
        span: sp(1, 5),
    });

    let rplan = plan_execution(&gr, &mir, &ExecutionLimits::default(), &PlanOptions::default())
        .expect("plan resident");
    let mut rinputs = BTreeMap::new();
    rinputs.insert(
        rin,
        GraphBufferData {
            shape: shape.clone(),
            values: (0..10).map(|i| Value::F32(i as f32)).collect(),
        },
    );
    let mut session = ResidentLoopSession::new(&gr, &mir, &rplan, rinputs.clone()).expect("session");
    for _ in 0..4 {
        session.run_frame(&[]).expect("frame");
    }
    assert_eq!(session.metrics().host_copy_bytes, 0);
    assert_eq!(session.metrics().implicit_full_readback_bytes, 0);
    assert_eq!(session.metrics().loop_allocations, 0);
    let live = session.frame_live_bytes();
    assert_eq!(live.len(), 4);
    assert_eq!(live[0], (10 + 10 + 8) * 4, "rin(10) + verts(10) + frame(8) f32");
    assert!(live.iter().all(|&b| b == live[0]));

    // 3. Flipping host_copy / implicit_readback flags on Render stage must charge vertex bytes.
    let mut rplan_copy = rplan;
    for stage in &mut rplan_copy.stages {
        if let slime_mir::graph::StageKind::Render {
            host_copy,
            implicit_readback,
            ..
        } = &mut stage.kind
        {
            *host_copy = true;
            *implicit_readback = true;
        }
    }
    let copied = execute_planned_graph(&gr, &mir, &rplan_copy, rinputs).expect("exec copied");
    assert_eq!(copied.metrics.host_copy_bytes, 40);
    assert_eq!(copied.metrics.implicit_full_readback_bytes, 40);
}
