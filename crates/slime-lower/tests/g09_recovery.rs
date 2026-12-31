//! Typed graph recovery at loss boundaries, including a live Metal submission.
use slime_lower::{compile_source, lower_to_mir};
use slime_mir::graph::*;
use slime_mir::{FuncId, Module, Span, Type};
use slime_vm::compute_graph::{GraphBufferData, GraphExecError};
use slime_vm::compute_recovery::{Checkpoint, Event, RecoveryError, RecoveryPolicy};
use slime_vm::Value;
use std::collections::BTreeMap;

#[cfg(target_os = "macos")]
#[path = "g09/metal.rs"]
mod metal;

struct Fixture {
    graph: ComputeGraph,
    mir: Module,
    inputs: BTreeMap<BufferHandle, GraphBufferData>,
    devices: Vec<DeviceCapabilities>,
}

fn fixture(numbers: &[i32]) -> Fixture {
    let (hir, checked) = compile_source("fn scale(i: i32) -> i32 { i * 3 }").expect("check");
    let mir = lower_to_mir("resume", &hir, &checked).expect("lower");
    let mut graph = ComputeGraph::new("scale");
    let shape = BufferShape::Dense1D(numbers.len() as u64);
    let span = Span::new(0, 1, 4);
    let mut add = |name: &str, lifetime| {
        BufferHandle::new(
            graph.add_buffer(BufferDecl {
                id: BufferId(0),
                name: name.into(),
                elem_ty: Type::I32,
                shape: shape.clone(),
                layout: BufferLayoutKind::Std430,
                lifetime,
                byte_capacity: None,
                span,
            }),
            0,
        )
    };
    let input = add("source", BufferLifetime::Input);
    let output = add("published", BufferLifetime::Output);
    graph.mark_input(input);
    graph.mark_output(output);
    graph.add_node(GraphNode {
        id: NodeId(0),
        name: "scale".into(),
        step: StepId(0),
        op: GraphOp::Map {
            kernel: FuncId(0),
            input,
            uniforms: vec![],
        },
        inputs: vec![EdgeAccess::read(input, span)],
        outputs: vec![EdgeAccess::write(output, span)],
        after: vec![],
        shape: shape.clone(),
        layout: BufferLayoutKind::Std430,
        numeric: NumericPolicy::default(),
        ordering: OrderingPolicy::Elementwise,
        traps: TrapPolicy::default(),
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Output,
        span,
    });
    let data = GraphBufferData {
        shape,
        values: numbers.iter().copied().map(Value::I32).collect(),
    };
    let mut software = DeviceCapabilities::scalar();
    software.kind = DeviceKind::Software;
    software.name = "host-vector".into();
    software.max_dispatch_elements = 2;
    Fixture {
        graph,
        mir,
        inputs: BTreeMap::from([(input, data)]),
        devices: vec![software, DeviceCapabilities::scalar()],
    }
}

impl Fixture {
    fn begin(&self, pinned: bool, limit: usize) -> Result<Checkpoint<'_>, RecoveryError> {
        Checkpoint::new(
            &self.graph,
            &self.mir,
            NodeId(0),
            &self.inputs,
            &self.devices,
            RecoveryPolicy {
                pinned,
                max_checkpoint_bytes: limit,
                tile_elements: 3,
            },
        )
    }
}

#[test]
fn failover_preserves_every_accepted_prefix_and_ignores_late_results() {
    let f = fixture(&[0, 1, 2, 3, 4]);
    for prefix in [0, 2, 4, 5] {
        let mut job = f.begin(false, usize::MAX).expect("admitted");
        let first = job.generation();
        while job.saved() < prefix {
            let ticket = job.issue().expect("live").expect("work");
            let answers: Vec<_> = ticket.range().map(|i| Value::I32(3 * i as i32)).collect();
            assert_eq!(job.complete(&ticket, &answers), Ok(Event::Saved));
            assert_eq!(job.complete(&ticket, &[]), Ok(Event::Stale));
        }
        let pending = job.issue().expect("issued");
        if prefix < 5 {
            assert_eq!(job.publish(), Err(RecoveryError::Incomplete));
        }
        assert_eq!(job.device_lost(&first), Ok(Event::Recovered));
        assert_eq!(job.device_lost(&first), Ok(Event::Stale));
        if let Some(ticket) = pending {
            assert_eq!(job.complete(&ticket, &[Value::I32(999)]), Ok(Event::Stale));
        }
        assert_eq!(job.saved(), prefix);
        job.finish_scalar().expect("resume");
        let result = job.publish().expect("one result");
        assert_eq!(
            result.values,
            vec![
                Value::I32(0),
                Value::I32(3),
                Value::I32(6),
                Value::I32(9),
                Value::I32(12)
            ]
        );
        assert_eq!(job.publish(), Err(RecoveryError::Closed));
        assert_eq!(job.device_lost(&first), Ok(Event::Stale));
    }
}

#[test]
fn loss_before_submission_and_scalar_traps_retain_the_global_index() {
    let f = fixture(&[1, 2, 3, 4, i32::MAX]);
    let mut job = f.begin(false, usize::MAX).expect("admitted");
    assert_eq!(job.device_lost(&job.generation()), Ok(Event::Recovered));
    assert!(matches!(
        job.finish_scalar(),
        Err(RecoveryError::Execution(GraphExecError::Trap {
            element: 4,
            ..
        }))
    ));
    assert_eq!(job.publish(), Err(RecoveryError::Closed));
}

#[test]
fn pin_oom_illegal_route_and_invalid_payload_never_publish() {
    let mut f = fixture(&[1, 2]);
    assert!(matches!(
        f.begin(false, 0),
        Err(RecoveryError::Budget { .. })
    ));
    {
        let mut pinned = f.begin(true, usize::MAX).expect("pinned");
        assert_eq!(
            pinned.device_lost(&pinned.generation()),
            Err(RecoveryError::PinnedLoss)
        );
        assert_eq!(pinned.publish(), Err(RecoveryError::Closed));
    }
    f.devices[1].max_dispatch_elements = 0;
    let mut job = f.begin(false, usize::MAX).expect("primary");
    assert_eq!(
        job.device_lost(&job.generation()),
        Err(RecoveryError::NoDevice)
    );
    assert_eq!(job.publish(), Err(RecoveryError::Closed));
    let mut a = f.begin(false, usize::MAX).expect("primary");
    let mut b = f.begin(false, usize::MAX).expect("other");
    let first = a.issue().expect("issue").expect("first");
    let other = b.issue().expect("issue").expect("other");
    assert_eq!(a.complete(&other, &[]), Ok(Event::Stale));
    assert_eq!(
        a.complete(&first, &[Value::Bool(true), Value::Bool(false)]),
        Err(RecoveryError::InvalidCompletion)
    );
    assert_eq!(a.publish(), Err(RecoveryError::Closed));
}

#[test]
fn impure_work_is_rejected_before_launch_and_empty_work_can_publish() {
    let mut f = fixture(&[]);
    assert!(f
        .begin(false, 0)
        .expect("empty")
        .publish()
        .expect("result")
        .values
        .is_empty());
    f.graph.nodes[0].purity = PurityContract::GpuDraw;
    assert!(f.begin(false, usize::MAX).is_err());
}

#[test]
fn malformed_launches_do_not_reach_a_backend() {
    let mut f = fixture(&[1, 2]);
    f.inputs.values_mut().next().expect("source").shape = BufferShape::Dense2D { rows: 2, cols: 1 };
    assert!(f.begin(false, usize::MAX).is_err());
    let mut f = fixture(&[1, 2]);
    if let GraphOp::Map { uniforms, .. } = &mut f.graph.nodes[0].op {
        uniforms.push(BufferValue::Bool(false));
    }
    assert!(f.begin(false, usize::MAX).is_err());
    let mut f = fixture(&[1, 2]);
    f.devices[0] = DeviceCapabilities::webgpu_baseline();
    assert!(matches!(
        f.begin(true, usize::MAX),
        Err(RecoveryError::NoDevice)
    ));
    assert_eq!(
        f.begin(false, usize::MAX).expect("legal CPU").device().kind,
        DeviceKind::Scalar
    );
}

#[test]
fn pinned_loss_after_completion_and_non_loss_errors_are_terminal() {
    let f = fixture(&[1]);
    let mut job = f.begin(true, usize::MAX).expect("pinned");
    let token = job.issue().expect("issue").expect("only tile");
    assert!(matches!(job.issue(), Err(RecoveryError::Busy)));
    job.complete(&token, &[Value::I32(3)]).expect("ready");
    assert_eq!(
        job.device_lost(&job.generation()),
        Err(RecoveryError::PinnedLoss)
    );
    assert_eq!(job.publish(), Err(RecoveryError::Closed));

    let mut job = f.begin(false, usize::MAX).expect("auto");
    let token = job.issue().expect("issue").expect("only tile");
    let bad =
        slime_gpu::GpuError::new(slime_gpu::GpuErrorKind::ShaderInvalid, "unsupported layout");
    assert!(matches!(
        job.failed(&token, bad),
        Err(RecoveryError::Device(
            slime_gpu::GpuErrorKind::ShaderInvalid,
            _
        ))
    ));
    assert_eq!(job.publish(), Err(RecoveryError::Closed));
}

#[test]
fn checked_zip_with_uniform_skips_illegal_devices_and_honors_a_tight_budget() {
    let mut f = fixture(&[3, 4, 5]);
    let (hir, checked) =
        compile_source("fn mix(a: i32, b: i32, offset: i32) -> i32 { a - b + offset }")
            .expect("check");
    f.mir = lower_to_mir("mix", &hir, &checked).expect("lower");
    let input = f.graph.nodes[0].inputs[0].buffer;
    let mut rhs = f.graph.buffers[0].clone();
    rhs.name = "right".into();
    let b = BufferHandle::new(f.graph.add_buffer(rhs), 0);
    f.graph.mark_input(b);
    f.graph.nodes[0].op = GraphOp::Zip {
        kernel: FuncId(0),
        inputs: vec![input, b],
        uniforms: vec![BufferValue::I32(7)],
    };
    f.graph.nodes[0]
        .inputs
        .push(EdgeAccess::read(b, Span::synthetic()));
    f.inputs.insert(
        b,
        GraphBufferData {
            shape: BufferShape::Dense1D(3),
            values: [2, 5, 8].map(Value::I32).to_vec(),
        },
    );
    f.devices.insert(1, DeviceCapabilities::webgpu_baseline());
    let budget = 9 * size_of::<Value>() + size_of::<BufferValue>();
    assert!(matches!(
        f.begin(false, budget - 1),
        Err(RecoveryError::Budget { .. })
    ));
    let mut job = f.begin(false, budget).expect("exact budget");
    let first = job.issue().expect("issue").expect("two lanes");
    assert_eq!(job.columns(&first).expect("source").count(), 2);
    job.complete(&first, &[Value::I32(8), Value::I32(6)])
        .expect("prefix");
    assert!(job.columns(&first).is_none());
    job.device_lost(&job.generation()).expect("recover");
    assert_eq!(job.device().kind, DeviceKind::Scalar);
    job.finish_scalar().expect("finish");
    assert_eq!(
        job.publish().expect("result").values,
        [8, 6, 4].map(Value::I32)
    );
}

#[test]
fn dispatch_tiles_cannot_mask_short_bindings_or_output_capacity() {
    let mut f = fixture(&[0, 1, 2, 3, 4, 5]);
    let shape = BufferShape::Dynamic1D { max_len: Some(10) };
    f.graph.nodes[0].shape = shape.clone();
    for binding in &mut f.graph.buffers {
        binding.shape = shape.clone();
    }
    f.devices[0].max_buffer_bytes = 23;
    assert!(matches!(
        f.begin(true, usize::MAX),
        Err(RecoveryError::NoDevice)
    ));
    f.devices[0].max_buffer_bytes = 24;
    assert!(f.begin(true, usize::MAX).is_ok());
    f.graph.buffers[1].byte_capacity = Some(23);
    assert!(matches!(
        f.begin(false, usize::MAX),
        Err(RecoveryError::InvalidInput)
    ));
}
