//! Real dispatch and asynchronous readback, followed by a forced device loss
//! at the host session boundary. No privileged device reset is attempted.
use super::*;
use slime_gpu::backend::{DispatchMode, GpuExecutionSession};
use slime_gpu::capabilities::{FeatureRequest, GpuFeatureFlags};
use slime_gpu::exclusivity::GpuAccessMode;
use slime_gpu::resources::{
    BufferDesc, BufferUsage, ByteSpan, MemoryKind, QueueId, SubmissionBinding, SubresourceSpan,
};
use slime_gpu::{GpuErrorKind, NativeGpuDriver};
use std::{path::Path, process::Command};

#[test]
fn metal_readback_then_lost_submission_resumes_at_first_unsaved_lane() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let binary = root.join("target/slime-rt-gpu/slime_gpu_metal");
    if !binary.exists() {
        assert!(Command::new("bash")
            .current_dir(&root)
            .arg("runtime/slime-rt-gpu/build.sh")
            .status()
            .expect("build native runtime")
            .success());
    }
    let driver = NativeGpuDriver::spawn(&binary).expect("Metal driver");
    let mut session = GpuExecutionSession::new(
        driver,
        1 << 20,
        FeatureRequest {
            required: GpuFeatureFlags::ASYNC_READBACK,
            ..FeatureRequest::default()
        },
    )
    .expect("Metal session");

    let mut f = fixture(&[-8, 0, 7, 10, i32::MAX, 9, 15]);
    let (hir, check) =
        compile_source("fn scale(i: i32) -> i32 { i.wrapping_mul(3) }").expect("wrapping graph");
    f.mir = lower_to_mir("wrapping", &hir, &check).expect("lower");
    f.graph.nodes[0].numeric.overflow = OverflowPolicy::Wrapping;
    f.devices[0] = DeviceCapabilities::metal_apple();
    let mut job = f.begin(false, usize::MAX).expect("admitted");
    assert_eq!(job.device().kind, DeviceKind::Metal);
    let shader = br#"
        #include <metal_stdlib>
        using namespace metal;
        kernel void scale(device const uint *src [[buffer(0)]],
                          device uint *dst [[buffer(1)]],
                          uint i [[thread_position_in_grid]]) {
            dst[i] = src[i] * 3u;
        }
    "#;
    let pipeline = session
        .compile_pipeline("scale", [1, 1, 1], shader)
        .expect("compile");
    let mut buffer = |usage| {
        session
            .create_buffer(BufferDesc {
                label: "private".into(),
                byte_size: 12,
                memory: MemoryKind::DeviceLocal,
                usage: BufferUsage::STORAGE.union(usage),
            })
            .expect("storage")
    };
    let input = buffer(BufferUsage::HOST_WRITE);
    let output = buffer(BufferUsage::MAP_READ);
    let bind = |buffer, binding, access| SubmissionBinding {
        buffer,
        group: 0,
        binding,
        access,
        span: SubresourceSpan::Bytes(ByteSpan::whole(12)),
    };
    let bindings = [
        bind(input, 0, GpuAccessMode::Read),
        bind(output, 1, GpuAccessMode::ReadWrite),
    ];
    for start in [0, 3] {
        let tile = job.issue().expect("issue").expect("tile");
        assert_eq!(tile.range(), start..start + 3);
        let data: Vec<u8> = job
            .columns(&tile)
            .expect("input")
            .flatten()
            .flat_map(|v| match v {
                Value::I32(x) => x.to_le_bytes(),
                _ => panic!("unexpected lane"),
            })
            .collect();
        session.write_buffer(input, 0, &data).expect("upload");
        let sub = session
            .dispatch(
                QueueId(0),
                pipeline,
                DispatchMode::Direct([3, 1, 1]),
                &bindings,
                &[],
                false,
                true,
            )
            .expect("dispatch");
        let read = session
            .begin_async_readback(sub, output, ByteSpan::whole(12))
            .expect("readback");
        if start == 0 {
            let data = session.wait_readback(read).expect("first tile");
            let lanes: Vec<_> = data
                .chunks_exact(4)
                .map(|x| Value::I32(i32::from_le_bytes(x.try_into().expect("i32"))))
                .collect();
            assert_eq!(job.complete(&tile, &lanes), Ok(Event::Saved));
        } else {
            session.mark_device_lost("G09 forced loss after dispatch");
            let err = session.wait_readback(read).expect_err("abandoned readback");
            assert_eq!(err.kind, GpuErrorKind::DeviceLost);
            assert_eq!(job.failed(&tile, err), Ok(Event::Recovered));
            assert_eq!(job.complete(&tile, &[]), Ok(Event::Stale));
            session.recover_device().expect("recover Metal process");
        }
    }
    assert_eq!(job.saved(), 3);
    assert_eq!(job.device().kind, DeviceKind::Scalar);
    job.finish_scalar().expect("scalar continuation");
    assert_eq!(
        job.publish().expect("one result").values,
        [-8i32, 0, 7, 10, i32::MAX, 9, 15].map(|n| Value::I32(n.wrapping_mul(3)))
    );
}
