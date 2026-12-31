//! Real render readback must return tight rows, including odd widths.
#![cfg(target_os = "macos")]

use slime_gpu::native_rt::NativeGpuDriver;
use std::{path::Path, process::Command};

#[test]
fn readback_preserves_every_row_at_unaligned_widths() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = root.join("target/metal-readback");
    let built = Command::new("bash")
        .arg(root.join("runtime/slime-rt-gpu/build.sh"))
        .arg(&out)
        .status()
        .expect("build Metal runtime");
    assert!(built.success());
    let mut driver = NativeGpuDriver::spawn(&out.join("slime_gpu_metal")).expect("Metal runtime");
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
