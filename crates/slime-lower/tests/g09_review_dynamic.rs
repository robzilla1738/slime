//! Verify recovery with two versioned inputs, a uniform and dynamic shape.
use slime_lower::{compile_source, lower_to_mir};
use slime_mir::graph::*;
use slime_mir::{Module, Span, Type};
use slime_vm::compute_graph::GraphBufferData;
use slime_vm::compute_recovery::{Checkpoint, Event, RecoveryError, RecoveryPolicy};
use slime_vm::Value;
use std::collections::BTreeMap;

struct Fixture {
    mir: Module,
    graph: ComputeGraph,
    buffers: BTreeMap<BufferHandle, GraphBufferData>,
}

fn zip() -> Fixture {
    let (hir, check) = compile_source("fn diff(x:i32, y:i32, z:i32) -> i32 { (x-y)*z }")
        .expect("checked difference kernel");
    let mir = lower_to_mir("replay", &hir, &check).expect("lower difference");
    let mut graph = ComputeGraph::new("zip");
    let mut buffers = BTreeMap::new();
    let span = Span::synthetic();
    let shape = BufferShape::Dynamic1D { max_len: Some(10) };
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
    let x = add("left", BufferLifetime::Input);
    let y = add("right", BufferLifetime::Input);
    let out = add("result", BufferLifetime::Output);
    graph.mark_output(out);
    for (buffer, step) in [(x, 3), (y, 1)] {
        graph.mark_input(buffer);
        buffers.insert(
            buffer,
            GraphBufferData {
                shape: BufferShape::Dense1D(6),
                values: (1..=6).map(|n| Value::I32(n * step)).collect(),
            },
        );
    }
    graph.add_node(GraphNode {
        id: NodeId(0),
        name: "zip".into(),
        step: StepId(0),
        op: GraphOp::Zip {
            kernel: mir.func_by_name("diff").expect("diff").id,
            inputs: vec![x, y],
            uniforms: vec![BufferValue::I32(4)],
        },
        inputs: vec![EdgeAccess::read(x, span), EdgeAccess::read(y, span)],
        outputs: vec![EdgeAccess::write(out, span)],
        after: vec![],
        shape,
        layout: BufferLayoutKind::Std430,
        numeric: NumericPolicy::default(),
        ordering: OrderingPolicy::Elementwise,
        traps: TrapPolicy::default(),
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Output,
        span,
    });
    Fixture {
        mir,
        graph,
        buffers,
    }
}

impl Fixture {
    fn checkpoint<'a>(
        &'a self,
        devices: &'a [DeviceCapabilities],
    ) -> Result<Checkpoint<'a>, RecoveryError> {
        Checkpoint::new(
            &self.graph,
            &self.mir,
            NodeId(0),
            &self.buffers,
            devices,
            RecoveryPolicy {
                pinned: false,
                max_checkpoint_bytes: 18 * size_of::<Value>() + size_of::<BufferValue>(),
                tile_elements: 3,
            },
        )
    }
}

#[test]
fn identical_ranges_on_different_generations_cannot_advance_a_new_zip() -> Result<(), RecoveryError>
{
    let inputs = zip();
    let mut software = DeviceCapabilities::scalar();
    software.kind = DeviceKind::Software;
    let devices = [software, DeviceCapabilities::scalar()];
    let mut first = inputs.checkpoint(&devices)?;
    let mut second = inputs.checkpoint(&devices)?;
    let prefix = first.issue()?.expect("private prefix");
    let wrong = second.issue()?.expect("other stage");
    assert_eq!(first.complete(&wrong, &[])?, Event::Stale);
    assert_eq!(
        first.complete(&prefix, &[Value::I32(8), Value::I32(16), Value::I32(24)])?,
        Event::Saved
    );
    let old = first.issue()?.expect("suffix");
    assert_eq!(old.range(), 3..6);
    assert_eq!(first.device_lost(&first.generation())?, Event::Recovered);
    let pending = first.issue()?.expect("new suffix");
    assert_eq!(pending.range(), old.range());
    assert_eq!(first.complete(&old, &[])?, Event::Stale);
    assert_eq!(first.saved(), 3);
    assert!(first.columns(&old).is_none());
    assert_eq!(first.columns(&pending).expect("active").count(), 2);
    assert_eq!(
        first.complete(&pending, &[Value::I32(32), Value::I32(40), Value::I32(48)])?,
        Event::Saved
    );
    let mut replay = inputs.checkpoint(&devices)?;
    replay.device_lost(&replay.generation())?;
    replay.finish_scalar()?;
    let result = first.publish()?;
    assert_eq!(result.shape, BufferShape::Dense1D(6));
    assert_eq!(result, replay.publish()?);
    assert!(matches!(first.publish(), Err(RecoveryError::Closed)));
    Ok(())
}

#[test]
fn dynamic_1d_input_rejects_equal_size_matrix() {
    let mut fixture = zip();
    fixture.buffers.values_mut().next().expect("input").shape =
        BufferShape::Dense2D { rows: 2, cols: 3 };
    assert!(matches!(
        fixture.checkpoint(&[DeviceCapabilities::scalar()]),
        Err(RecoveryError::InvalidInput)
    ));
}

#[test]
fn dynamic_1d_refuses_a_device_that_cannot_hold_one_element() -> Result<(), RecoveryError> {
    let fixture = zip();
    let mut device = DeviceCapabilities::scalar();
    device.kind = DeviceKind::Software;
    device.max_buffer_bytes = 3;
    let devices = [device, DeviceCapabilities::scalar()];
    let checkpoint = fixture.checkpoint(&devices)?;
    assert_eq!(checkpoint.device().kind, DeviceKind::Scalar);
    Ok(())
}
