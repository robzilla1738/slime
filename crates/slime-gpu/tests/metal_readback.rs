//! Real Metal driver checks for readback, shader input and fence replies.
#![cfg(target_os = "macos")]

use slime_gpu::backend::{AsyncPollStatus, DispatchMode, GpuBackendDriver};
use slime_gpu::error::GpuErrorKind;
use slime_gpu::native_rt::NativeGpuDriver;
use slime_gpu::resources::QueueId;
use std::{path::Path, process::Command, sync::OnceLock};

fn metal_driver() -> NativeGpuDriver {
    static BUILT: OnceLock<()> = OnceLock::new();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = root
        .join("target/metal-readback")
        .join(std::process::id().to_string());
    BUILT.get_or_init(|| {
        let built = Command::new("bash")
            .arg(root.join("runtime/slime-rt-gpu/build.sh"))
            .arg(&out)
            .status()
            .expect("build Metal runtime");
        assert!(built.success());
    });
    NativeGpuDriver::spawn(&out.join("slime_gpu_metal")).expect("Metal runtime")
}

const KERNEL: &[u8] = b"#include <metal_stdlib>\nusing namespace metal;\nkernel void noop() {}";

#[test]
fn invalid_text_does_not_interrupt_the_next_shader_request() {
    let mut driver = metal_driver();
    let err = driver
        .compile_pipeline(1, "noop", [1; 3], &[0xff])
        .expect_err("invalid UTF-8");
    assert_eq!(err.kind, GpuErrorKind::ShaderInvalid);
    driver
        .compile_pipeline(2, "noop", [1; 3], KERNEL)
        .expect("valid MSL");
}

#[test]
fn repeated_wait_and_poll_keep_timestamps_until_recovery() {
    let mut driver = metal_driver();
    driver
        .compile_pipeline(1, "noop", [1; 3], KERNEL)
        .expect("compile");
    let mut fences = Vec::new();
    for asynchronous in [true, false] {
        let (fence, initial) = driver
            .submit_dispatch(
                QueueId(0),
                1,
                DispatchMode::Direct([1; 3]),
                &[],
                &[],
                true,
                asynchronous,
            )
            .expect("submit");
        fences.push(fence);
        let first_poll = driver.poll_fence(fence).expect("initial poll");
        let ns = driver.wait_fence(fence).expect("first wait");
        assert!(ns.is_some());
        if asynchronous {
            assert_eq!(initial, None);
        } else {
            assert_eq!(initial, ns);
            assert_eq!(first_poll, AsyncPollStatus::Ready(ns));
        }
        if let AsyncPollStatus::Ready(early) = first_poll {
            assert_eq!(early, ns);
        }
        assert_eq!(driver.wait_fence(fence).expect("second wait"), ns);
        assert_eq!(
            driver.poll_fence(fence).expect("poll after wait"),
            AsyncPollStatus::Ready(ns)
        );
    }
    driver.recover_device().expect("reset queues");
    for fence in fences {
        let err = driver.poll_fence(fence).expect_err("stale fence");
        assert_eq!(err.kind, GpuErrorKind::StaleHandle);
    }
}

#[test]
fn readback_preserves_every_row_at_unaligned_widths() {
    let mut driver = metal_driver();
    let shader = r#"
#include <metal_stdlib>
using namespace metal;
vertex float4 full_screen(uint i [[vertex_id]]) {
    return float4((i & 1) ? 1.0 : -1.0, (i & 2) ? 1.0 : -1.0, 0.0, 1.0);
}
fragment float4 coordinates(float4 pos [[position]]) {
    return float4(floor(pos.xy), 17.0f, 255.0f) / 255.0f;
}
"#;
    for (width, height) in [(7, 3), (67, 9)] {
        let pixels = driver
            .render_quad(width, height, "full_screen", "coordinates", shader)
            .expect("render coordinate grid");
        assert_eq!(pixels.len(), (width * height * 4) as usize);
        for (i, pixel) in pixels.chunks_exact(4).enumerate() {
            let x = i as u32 % width;
            let y = i as u32 / width;
            assert_eq!(pixel, [x as u8, y as u8, 17, 255], "pixel ({x}, {y})");
        }
    }
}
