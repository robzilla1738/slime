#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Blind adversarial review tests for Wave 1C PR #561 (helium-maple).
//! Written before reading `crates/slime-gpu/tests/w1c_native_rt_and_gpu.rs`.

use std::path::PathBuf;

use slime_gpu::backend::{DispatchMode, GpuBackendDriver};
use slime_gpu::error::GpuErrorKind;
use slime_gpu::native_rt::NativeGpuDriver;
use slime_gpu::resources::{BufferDesc, BufferUsage, DeviceBufferHandle, DeviceEpoch, MemoryKind, QueueId, TransferKind};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

fn spawn_metal() -> NativeGpuDriver {
    let bin = repo_root().join("target/slime-rt-gpu/slime_gpu_metal");
    if !bin.is_file() {
        let status = std::process::Command::new("bash")
            .arg(repo_root().join("runtime/slime-rt-gpu/build.sh"))
            .status()
            .expect("build slime_gpu_metal");
        assert!(status.success(), "runtime/slime-rt-gpu/build.sh failed");
    }
    NativeGpuDriver::spawn(&bin).expect("spawn live Metal driver")
}

fn alloc_rw(drv: &mut NativeGpuDriver, id: u32, bytes: u64) {
    drv.alloc_buffer(
        id,
        &BufferDesc {
            label: format!("adv_{id}"),
            byte_size: bytes,
            usage: BufferUsage::STORAGE
                .union(BufferUsage::COPY_SRC)
                .union(BufferUsage::COPY_DST)
                .union(BufferUsage::INDIRECT),
            memory: MemoryKind::Shared,
        },
    )
    .expect("alloc buffer");
}

#[test]
fn w1c_adv_submit_copy_bounds_overflow_overlap_and_parity() {
    let mut drv = spawn_metal();
    let (src, dst) = (10u32, 11u32);
    alloc_rw(&mut drv, src, 64);
    alloc_rw(&mut drv, dst, 64);

    let pattern: Vec<u8> = (0u8..64).map(|i| i.wrapping_mul(7).wrapping_add(3)).collect();
    drv.write_buffer(src, 0, &pattern).unwrap();
    drv.write_buffer(dst, 0, &[0xAAu8; 64]).unwrap();

    // u64 overflow in src_offset + len and dst_offset + len must fail closed.
    assert!(drv
        .submit_copy(QueueId(0), TransferKind::DeviceCopy, src, u64::MAX - 4, dst, 0, 8, &[], true, false)
        .is_err());
    assert!(drv
        .submit_copy(QueueId(0), TransferKind::DeviceCopy, src, 0, dst, u64::MAX - 4, 8, &[], true, false)
        .is_err());

    // OOB past buffer size must fail closed.
    assert!(drv
        .submit_copy(QueueId(0), TransferKind::DeviceCopy, src, 48, dst, 0, 32, &[], true, false)
        .is_err());
    assert!(drv
        .submit_copy(QueueId(0), TransferKind::DeviceCopy, src, 0, dst, 48, 32, &[], true, false)
        .is_err());

    // Overlapping same-buffer copy must fail closed.
    assert!(drv
        .submit_copy(QueueId(0), TransferKind::DeviceCopy, src, 0, src, 8, 16, &[], true, false)
        .is_err());
    assert!(drv
        .submit_copy(QueueId(0), TransferKind::DeviceCopy, src, 8, src, 0, 16, &[], true, false)
        .is_err());
    assert!(drv
        .submit_copy(QueueId(0), TransferKind::DeviceCopy, src, 8, src, 8, 8, &[], true, false)
        .is_err());

    // Stale/unknown buffer handle must fail closed.
    assert!(drv
        .submit_copy(QueueId(0), TransferKind::DeviceCopy, 999_999, 0, dst, 0, 8, &[], true, false)
        .is_err());
    assert!(drv
        .submit_copy(QueueId(0), TransferKind::DeviceCopy, src, 0, 999_999, 0, 8, &[], true, false)
        .is_err());

    // Invalid queue index must fail closed.
    let q_err = drv
        .submit_copy(QueueId(99), TransferKind::DeviceCopy, src, 0, dst, 0, 8, &[], true, false)
        .unwrap_err();
    assert_eq!(q_err.kind, GpuErrorKind::Unsupported);

    // Valid disjoint copy on live Metal 4 reproduces exact bytes without disturbing surrounding bytes.
    let (_fence, gpu_ns) = drv
        .submit_copy(QueueId(0), TransferKind::DeviceCopy, src, 12, dst, 20, 24, &[], true, false)
        .expect("disjoint copy should succeed on Metal");
    assert!(gpu_ns.is_some());
    let out = drv.read_buffer(dst, 0, 64).unwrap();
    assert!(out[..20].iter().all(|&b| b == 0xAA));
    assert_eq!(&out[20..44], &pattern[12..36]);
    assert!(out[44..].iter().all(|&b| b == 0xAA));

    // Disjoint same-buffer copy must succeed and reproduce exact bytes.
    drv.submit_copy(QueueId(0), TransferKind::DeviceCopy, src, 0, src, 32, 16, &[], true, false)
        .expect("disjoint same-buffer copy should succeed");
    let src_after = drv.read_buffer(src, 0, 64).unwrap();
    assert_eq!(&src_after[32..48], &pattern[0..16]);
    assert_eq!(&src_after[0..32], &pattern[0..32]);
    assert_eq!(&src_after[48..64], &pattern[48..64]);

    // Zero-length copy at end offset is harmless and succeeds.
    drv.submit_copy(QueueId(0), TransferKind::DeviceCopy, src, 64, dst, 64, 0, &[], true, false)
        .expect("zero-len boundary copy should succeed");

    // Indirect dispatch offset u64 overflow (`d.g1 + 12` wraps) must fail closed!
    let noop_msl = "#include <metal_stdlib>\nusing namespace metal;\nkernel void k(device uint *p [[buffer(0)]]) { p[0] = 1u; }\n";
    let pipe = drv.compile_pipeline(20, "k", [1, 1, 1], noop_msl.as_bytes()).unwrap();
    let ind_err = drv.submit_dispatch(
        QueueId(0),
        pipe.pipeline_id,
        DispatchMode::Indirect {
            args_buffer: DeviceBufferHandle {
                id: src,
                generation: 1,
                epoch: DeviceEpoch(1),
            },
            offset: u64::MAX - 4,
        },
        &[(dst, 0)],
        &[],
        true,
        false,
    );
    assert!(ind_err.is_err(), "indirect offset u64 wrap must fail closed!");
}

#[test]
fn w1c_adv_set_math_mode_fail_closed_and_default_safe_bit_exact() {
    let mut drv = spawn_metal();

    // Invalid math modes (including case mismatch and protocol injection) must fail closed.
    for bad in ["bogus", "", "SAFE", "Default", "safe\nALLOC 1 4 0", "safe ", " fast"] {
        let err = drv.set_math_mode(bad).unwrap_err();
        assert_eq!(err.kind, GpuErrorKind::Unsupported, "bad mode={bad:?}");
    }

    let msl = r#"
#include <metal_stdlib>
using namespace metal;
kernel void bitcheck(device const uint *in_bits [[buffer(0)]],
                     device uint *out_bits [[buffer(1)]],
                     uint gid [[thread_position_in_grid]]) {
    float a = as_type<float>(in_bits[gid]);
    float b = as_type<float>(in_bits[gid] ^ 0x00000001u);
    float c = a - b;
    float d = fma(a, 1.0f, 0.0f) - a;
    out_bits[gid] = as_type<uint>(c) ^ as_type<uint>(d);
}
"#;
    let inputs: [u32; 4] = [0x3f80_0000, 0x0000_0001, 0x7f7f_ffff, 0xbf80_0001];
    let raw_in: Vec<u8> = inputs.iter().flat_map(|w| w.to_le_bytes()).collect();
    let expected: Vec<u32> = inputs
        .iter()
        .map(|&w| {
            let a = f32::from_bits(w);
            let b = f32::from_bits(w ^ 1);
            (a - b).to_bits() ^ (a.mul_add(1.0, 0.0) - a).to_bits()
        })
        .collect();

    for (idx, mode) in ["default", "safe"].iter().enumerate() {
        drv.set_math_mode(mode).expect("valid math mode");
        let pipe = drv
            .compile_pipeline(30 + idx as u32, "bitcheck", [4, 1, 1], msl.as_bytes())
            .expect("compile bitcheck");
        let (ibuf, obuf) = (100 + idx as u32 * 2, 101 + idx as u32 * 2);
        alloc_rw(&mut drv, ibuf, 16);
        alloc_rw(&mut drv, obuf, 16);
        drv.write_buffer(ibuf, 0, &raw_in).unwrap();
        drv.submit_dispatch(
            QueueId(0),
            pipe.pipeline_id,
            DispatchMode::Direct([1, 1, 1]),
            &[(ibuf, 0), (obuf, 0)],
            &[],
            true,
            false,
        )
        .expect("dispatch bitcheck");
        let out_bytes = drv.read_buffer(obuf, 0, 16).unwrap();
        let got: Vec<u32> = out_bytes
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        // Normal lanes (0, 2, 3) must match IEEE-754 exactly in both default and safe modes.
        // Note: Apple Metal hardware flushes subnormal f32 (lane 1, 0x0000_0001) to zero even under
        // MTLMathModeSafe, which is why W03 exact mode uses pure-u32 software IEEE-754 RN kernels.
        assert_eq!(got[0], expected[0], "lane 0 mismatch in {mode}");
        assert_eq!(got[2], expected[2], "lane 2 mismatch in {mode}");
        assert_eq!(got[3], expected[3], "lane 3 mismatch in {mode}");
        if *mode == "safe" {
            assert!(got[1] == expected[1] || got[1] == 0, "unexpected lane 1 in safe: {:#x}", got[1]);
        }
        drv.release_buffer(ibuf).unwrap();
        drv.release_buffer(obuf).unwrap();
    }
}
