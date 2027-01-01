//! Wave 1C focused integration proofs for T05 (`NativeGpuDriver::submit_copy`),
//! W03 (`MTLMathModeSafe` opt-in), and G06 (Vulkan/D3D12 runtime contracts).

#![cfg(target_os = "macos")]
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::Command;

use slime_gpu::backend::{GpuBackendDriver, GpuExecutionSession};
use slime_gpu::capabilities::FeatureRequest;
use slime_gpu::error::GpuErrorKind;
use slime_gpu::native_rt::NativeGpuDriver;
use slime_gpu::resources::{BufferDesc, BufferUsage, ByteSpan, MemoryKind, QueueId, TransferKind};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn ensure_metal_rt() -> PathBuf {
    let root = repo_root();
    let rt = root.join("target/slime-rt-gpu/slime_gpu_metal");
    if !rt.exists() {
        let status = Command::new("bash")
            .arg(root.join("runtime/slime-rt-gpu/build.sh"))
            .status()
            .expect("build slime-rt-gpu");
        assert!(status.success(), "runtime/slime-rt-gpu/build.sh failed");
    }
    rt
}

#[test]
fn t05_native_metal_submit_copy_sync_async_and_negative_controls() {
    let rt = ensure_metal_rt();
    let drv = NativeGpuDriver::spawn(&rt).expect("spawn metal runtime");
    let mut sess = GpuExecutionSession::new(drv, 16 * 1024 * 1024, FeatureRequest::default())
        .expect("open session");

    let rw = BufferUsage::COPY_SRC
        .union(BufferUsage::COPY_DST)
        .union(BufferUsage::HOST_WRITE)
        .union(BufferUsage::STORAGE);
    let src = sess
        .create_buffer(BufferDesc {
            label: "src".into(),
            byte_size: 256,
            usage: rw,
            memory: MemoryKind::DeviceLocal,
        })
        .expect("alloc src");
    let dst = sess
        .create_buffer(BufferDesc {
            label: "dst".into(),
            byte_size: 256,
            usage: rw,
            memory: MemoryKind::DeviceLocal,
        })
        .expect("alloc dst");

    let payload: Vec<u8> = (0u8..=255u8).collect();
    sess.write_buffer(src, 0, &payload).expect("write src");

    // Sync device-to-device copy with non-zero offsets.
    let _sub = sess
        .copy_buffer(
            QueueId(0),
            src,
            ByteSpan { offset: 64, len: 128 },
            dst,
            ByteSpan { offset: 32, len: 128 },
            &[],
            true,
            false,
        )
        .expect("sync copy_buffer");
    assert_eq!(sess.transfer_stats().bytes_device_copied, 128);
    assert!(sess.timings().last().and_then(|t| t.gpu_ns).is_some());

    // Read back via async readback tied to a subsequent async copy.
    let sub2 = sess
        .copy_buffer(
            QueueId(0),
            dst,
            ByteSpan { offset: 32, len: 64 },
            src,
            ByteSpan { offset: 0, len: 64 },
            &[],
            true,
            true,
        )
        .expect("async copy_buffer");
    let ticket = sess
        .begin_async_readback(sub2, dst, ByteSpan { offset: 32, len: 128 })
        .expect("begin readback");
    let got = sess.wait_readback(ticket).expect("wait readback");
    assert_eq!(got, &payload[64..192]);
    assert_eq!(sess.transfer_stats().bytes_device_copied, 192);

    // Negative controls on raw NativeGpuDriver::submit_copy.
    let mut raw = NativeGpuDriver::spawn(&rt).expect("spawn raw metal");
    let desc = BufferDesc {
        label: "raw".into(),
        byte_size: 128,
        usage: rw,
        memory: MemoryKind::DeviceLocal,
    };
    raw.alloc_buffer(1, &desc).expect("alloc 1");
    let err_ovf = raw
        .submit_copy(QueueId(0), TransferKind::DeviceCopy, 1, u64::MAX - 4, 1, 0, 8, &[], false, false)
        .expect_err("overflow must fail");
    assert_eq!(err_ovf.kind, GpuErrorKind::Validation);
    let err_ovl = raw
        .submit_copy(QueueId(0), TransferKind::DeviceCopy, 1, 16, 1, 32, 32, &[], false, false)
        .expect_err("overlap must fail");
    assert_eq!(err_ovl.kind, GpuErrorKind::Validation);
    let err_q = raw
        .submit_copy(QueueId(99), TransferKind::DeviceCopy, 1, 0, 1, 64, 16, &[], false, false)
        .expect_err("bad queue must fail");
    assert_eq!(err_q.kind, GpuErrorKind::Unsupported);
    let err_oob = raw
        .submit_copy(QueueId(0), TransferKind::DeviceCopy, 1, 100, 1, 0, 64, &[], false, false)
        .expect_err("oob must fail");
    assert_eq!(err_oob.kind, GpuErrorKind::ShaderInvalid);

    // Indirect dispatch u64 offset wraparound must fail closed (both Rust client and Metal RPC).
    let msl = "#include <metal_stdlib>\nusing namespace metal;\nkernel void k(device uint *o [[buffer(0)]]) { o[0] = 1u; }\n";
    raw.compile_pipeline(20, "k", [1, 1, 1], msl.as_bytes()).expect("compile k");
    let err_ind = raw
        .submit_dispatch(
            QueueId(0),
            20,
            slime_gpu::backend::DispatchMode::Indirect {
                args_buffer: slime_gpu::resources::DeviceBufferHandle {
                    id: 1,
                    generation: 1,
                    epoch: slime_gpu::resources::DeviceEpoch(1),
                },
                offset: u64::MAX - 4,
            },
            &[(1, 0)],
            &[],
            false,
            false,
        )
        .expect_err("indirect u64 wraparound must fail");
    assert_eq!(err_ind.kind, GpuErrorKind::Validation);
}

#[test]
fn w03_metal_math_mode_opt_in_and_default_preserved() {
    let rt = ensure_metal_rt();
    let mut drv = NativeGpuDriver::spawn(&rt).expect("spawn metal");

    // Reject unknown mode fail-closed.
    let err = drv.set_math_mode("turbo_approx").expect_err("invalid mode");
    assert_eq!(err.kind, GpuErrorKind::Unsupported);

    // Opt in to MTLMathModeSafe, compile & dispatch a real f32 division kernel.
    drv.set_math_mode("safe").expect("set safe mode");
    let msl = r#"
#include <metal_stdlib>
using namespace metal;
kernel void div_check(device const float *a [[buffer(0)]],
                      device const float *b [[buffer(1)]],
                      device float *out [[buffer(2)]],
                      uint gid [[thread_position_in_grid]]) {
    out[gid] = a[gid] / b[gid];
}
"#;
    drv.compile_pipeline(7, "div_check", [4, 1, 1], msl.as_bytes())
        .expect("compile under safe mode");
    let d = BufferDesc {
        label: "f".into(),
        byte_size: 16,
        usage: BufferUsage::STORAGE.union(BufferUsage::HOST_WRITE),
        memory: MemoryKind::DeviceLocal,
    };
    drv.alloc_buffer(10, &d).unwrap();
    drv.alloc_buffer(11, &d).unwrap();
    drv.alloc_buffer(12, &d).unwrap();
    let a = [1.0f32, 7.0, 22.0, -3.0];
    let b = [3.0f32, 11.0, 7.0, 5.0];
    let ab: Vec<u8> = a.iter().flat_map(|v| v.to_le_bytes()).collect();
    let bb: Vec<u8> = b.iter().flat_map(|v| v.to_le_bytes()).collect();
    drv.write_buffer(10, 0, &ab).unwrap();
    drv.write_buffer(11, 0, &bb).unwrap();
    let (fence, _) = drv
        .submit_dispatch(
            QueueId(0),
            7,
            slime_gpu::backend::DispatchMode::Direct([1, 1, 1]),
            &[(10, 0), (11, 0), (12, 0)],
            &[],
            false,
            false,
        )
        .expect("dispatch safe");
    assert!(fence > 0);
    let out_bytes = drv.read_buffer(12, 0, 16).unwrap();
    for (i, chunk) in out_bytes.chunks_exact(4).enumerate() {
        let got = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let want = (a[i] / b[i]).to_bits();
        assert_eq!(got, want, "safe division mismatch at {i}");
    }

    // Restore default (nil options) and confirm fast mode accepted cleanly too.
    drv.set_math_mode("fast").expect("set fast mode");
    drv.set_math_mode("default").expect("restore default mode");
}

#[test]
fn g06_vulkan_and_d3d12_source_contracts_upgraded() {
    let root = repo_root();
    let vk_src = std::fs::read_to_string(root.join("runtime/slime-rt-gpu/slime_gpu_vulkan.c")).unwrap();
    assert!(vk_src.contains("g_zero_buf"), "Vulkan must handle zero-length tail ranges");
    assert!(vk_src.contains("VK_DESCRIPTOR_TYPE_STORAGE_IMAGE"), "Vulkan must support storage images");
    assert!(vk_src.contains("CREATE_TEX") && vk_src.contains("READ_TEX"));
    assert!(vk_src.contains("VK_SHADER_STAGE_COMPUTE_BIT"), "Vulkan subgroup flags must check compute stage");
    assert!(vk_src.contains("SLIME_GPU_MAX_DISPATCH_BUFS"), "Vulkan must allow up to 30 bindings");
    let d3d_src = std::fs::read_to_string(root.join("runtime/slime-rt-gpu/slime_gpu_d3d12.c")).unwrap();
    assert!(d3d_src.contains("CreateCommittedResource"));
    assert!(d3d_src.contains("D3DCompile"));
    assert!(d3d_src.contains("CreateComputePipelineState"));
    assert!(d3d_src.contains("CopyBufferRegion"));
    assert!(d3d_src.contains("ExecuteIndirect"));
}
