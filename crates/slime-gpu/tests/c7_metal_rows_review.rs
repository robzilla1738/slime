//! Actual render-pass readback must have tightly packed rows after resizing.
#![cfg(target_os = "macos")]

use slime_gpu::{resources::QueueId, DispatchMode, GpuBackendDriver, NativeGpuDriver};
use std::{path::Path, process::Command};

const SHADER: &str = r#"
#include <metal_stdlib>
using namespace metal;
vertex float4 corners(uint id [[vertex_id]]) {
    return float4((id & 1) ? 1.0 : -1.0, (id & 2) ? 1.0 : -1.0, 0.0, 1.0);
}
fragment float4 stripes(float4 p [[position]]) {
    return float4(uint(p.x) & 1, uint(p.y) & 1, 1.0, 1.0);
}
kernel void fill_tex(texture2d<float, access::write> tex [[texture(0)]],
                     uint2 p [[thread_position_in_grid]]) {
    tex.write(float4(p.x, p.y, -0.5, 2.0), p);
}
"#;

#[test]
fn odd_row_widths_keep_pixel_order_across_repeated_render_passes() {
    let runtime = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../runtime/slime-rt-gpu");
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("metal-row-review");
    let build = Command::new("bash")
        .arg(runtime.join("build.sh"))
        .arg(&out)
        .status()
        .expect("launch runtime build");
    assert!(build.success());
    let mut gpu = NativeGpuDriver::spawn(&out.join("slime_gpu_metal")).expect("Metal driver");
    gpu.create_storage_texture(1, 3, 5, "rgba32float")
        .expect("float texture");
    gpu.compile_pipeline(1, "fill_tex", [3, 5, 1], SHADER.as_bytes())
        .expect("texture writer");
    gpu.submit_dispatch_with_textures(
        QueueId(0),
        1,
        DispatchMode::Direct([1, 1, 1]),
        &[],
        &[1],
        &[],
        false,
    )
    .expect("fill texture");
    let floats: Vec<u8> = (0..5)
        .flat_map(|y| {
            (0..3).flat_map(move |x| {
                [x as f32, y as f32, -0.5, 2.0]
                    .into_iter()
                    .flat_map(f32::to_le_bytes)
            })
        })
        .collect();
    for (width, height) in [(13, 5), (1, 7), (65, 3), (13, 5)] {
        assert_eq!(gpu.read_storage_texture(1).expect("float readback"), floats);
        let bytes = gpu
            .render_quad(width, height, "corners", "stripes", SHADER)
            .expect("render stripes");
        assert_eq!(bytes.len(), (width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                let offset = ((y * width + x) * 4) as usize;
                let expected = [(x % 2) as u8 * 255, (y % 2) as u8 * 255, 255, 255];
                assert_eq!(
                    bytes[offset..offset + 4],
                    expected,
                    "{width}×{height} at {x},{y}"
                );
            }
        }
    }
}
