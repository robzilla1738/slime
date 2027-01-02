//! Live parity and latency benchmark comparing `slime_gpu_inproc::InprocGpuDriver`
//! (`-DSLIME_GPU_LIB` zero-RPC C ABI) against `slime_gpu::NativeGpuDriver::spawn` (stdio RPC).

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use slime_gpu::{
    compile_gpu_module, AsyncPollStatus, BackendLimits, BufferDesc, BufferUsage, CompileOptions,
    DispatchMode, GpuAddressSpace, GpuBackendDriver, GpuBinaryOp, GpuBuiltin, GpuError,
    GpuErrorKind, GpuExpr, GpuFunction, GpuGlobalVar, GpuIoBinding, GpuLiteral, GpuModule,
    GpuParam, GpuPlace, GpuReturn, GpuStage, GpuStmt, GpuType, MemoryKind, NativeGpuDriver,
    QueueId, TransferKind,
};
use slime_gpu_inproc::InprocGpuDriver;

fn build_rt() -> PathBuf {
    static NEXT_DIR: AtomicU64 = AtomicU64::new(0);
    if let Ok(p) = std::env::var("SLIME_GPU_RT_DIR") {
        let dir = PathBuf::from(p);
        if dir.exists() {
            return dir;
        }
    }
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let seq = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
    let out = std::env::temp_dir().join(format!("slime_g08_rt_{}_{}", std::process::id(), seq));
    let status = Command::new("bash")
        .arg(root.join("runtime/slime-rt-gpu/build.sh"))
        .arg(&out)
        .status()
        .expect("build slime-rt-gpu");
    assert!(status.success(), "runtime/slime-rt-gpu/build.sh failed");
    out
}

fn build_axpy_bundle() -> slime_gpu::CompiledGpuBundle {
    let mut m = GpuModule::new("g08_axpy");
    let g_a = m.add_global(GpuGlobalVar {
        name: "a".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    let g_out = m.add_global(GpuGlobalVar {
        name: "out".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    let gid_x = GpuExpr::Swizzle {
        base: Box::new(GpuExpr::Param(0)),
        components: vec![0],
    };
    m.add_function(GpuFunction {
        name: "axpy".into(),
        params: vec![GpuParam {
            mutable: false,
            name: "gid".into(),
            ty: GpuType::vec3u(),
            binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
        }],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body: vec![GpuStmt::Assign {
            target: GpuPlace::global(g_out).index(gid_x.clone()),
            value: GpuExpr::Binary {
                op: GpuBinaryOp::Add,
                lhs: Box::new(GpuExpr::Binary {
                    op: GpuBinaryOp::Mul,
                    lhs: Box::new(GpuExpr::Index {
                        base: Box::new(GpuExpr::Global(g_a)),
                        index: Box::new(gid_x),
                    }),
                    rhs: Box::new(GpuExpr::Literal(GpuLiteral::F32(2.5))),
                }),
                rhs: Box::new(GpuExpr::Literal(GpuLiteral::F32(1.0))),
            },
        }],
    });
    compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default())
        .expect("compile axpy bundle")
}

trait ExtDriver: GpuBackendDriver {
    fn set_math(&mut self, mode: &str) -> Result<(), GpuError>;
    fn fault(&mut self, mode: &str) -> Result<(), GpuError>;
}

impl ExtDriver for NativeGpuDriver {
    fn set_math(&mut self, mode: &str) -> Result<(), GpuError> {
        self.set_math_mode(mode)
    }
    fn fault(&mut self, mode: &str) -> Result<(), GpuError> {
        self.inject_fault(mode)
    }
}

impl ExtDriver for InprocGpuDriver {
    fn set_math(&mut self, mode: &str) -> Result<(), GpuError> {
        self.set_math_mode(mode)
    }
    fn fault(&mut self, mode: &str) -> Result<(), GpuError> {
        self.inject_fault(mode)
    }
}

fn run_workload<D: ExtDriver>(
    drv: &mut D,
    bundle: &slime_gpu::CompiledGpuBundle,
    is_metal: bool,
    input: &[f32],
    iters: usize,
) -> (Vec<u32>, Vec<u32>, f64, f64) {
    let entry = &bundle.manifest.entry_points[0];
    let (entry_name, shader_bytes): (&str, Vec<u8>) = if is_metal {
        let msl = format!("#pragma clang fp contract(off)\n{}", bundle.shaders.msl);
        (entry.msl_name.as_str(), msl.into_bytes())
    } else {
        let spv: Vec<u8> = bundle
            .shaders
            .spirv_words
            .iter()
            .flat_map(|w| w.to_le_bytes())
            .collect();
        (entry.shader_name.as_str(), spv)
    };
    if is_metal {
        drv.set_math("safe").expect("safe math mode");
    }
    drv.compile_pipeline(1, entry_name, [64, 1, 1], &shader_bytes)
        .expect("compile pipeline");

    let nbytes = (input.len() * 4) as u64;
    let desc = BufferDesc {
        label: "buf".into(),
        byte_size: nbytes,
        usage: BufferUsage::STORAGE
            .union(BufferUsage::COPY_DST)
            .union(BufferUsage::COPY_SRC),
        memory: MemoryKind::DeviceLocal,
    };
    drv.alloc_buffer(1, &desc).expect("alloc buf 1");
    drv.alloc_buffer(2, &desc).expect("alloc buf 2");
    drv.alloc_buffer(3, &desc).expect("alloc buf 3");
    let in_bytes: Vec<u8> = input.iter().flat_map(|v| v.to_le_bytes()).collect();
    drv.write_buffer(1, 0, &in_bytes).expect("write buf 1");

    let groups = (input.len() as u32).div_ceil(64);
    drv.submit_dispatch(QueueId(0), 1, DispatchMode::Direct([groups, 1, 1]), &[(1, 0), (2, 0)], &[], true, false)
        .expect("warmup");

    let t_disp = Instant::now();
    for _ in 0..iters {
        drv.submit_dispatch(QueueId(0), 1, DispatchMode::Direct([groups, 1, 1]), &[(1, 0), (2, 0)], &[], true, false)
            .expect("resident dispatch");
    }
    let disp_us = t_disp.elapsed().as_secs_f64() * 1e6 / iters as f64;

    let (af, af_ns) = drv
        .submit_dispatch(QueueId(0), 1, DispatchMode::Direct([groups, 1, 1]), &[(1, 0), (2, 0)], &[], true, true)
        .expect("async dispatch");
    assert!(af_ns.is_none(), "async dispatch should not report gpu_ns before wait");
    let _ = drv.poll_fence(af).expect("poll");
    let _ = drv.wait_fence(af).expect("wait");
    let (cf, _) = drv
        .submit_copy(QueueId(0), TransferKind::DeviceCopy, 2, 0, 3, 0, nbytes, &[af], true, false)
        .expect("copy blit");
    assert!(matches!(drv.poll_fence(cf).expect("poll copy"), AsyncPollStatus::Ready(_)));

    let t_rt = Instant::now();
    let mut last = Vec::new();
    for _ in 0..iters {
        drv.write_buffer(1, 0, &in_bytes).expect("rt write");
        drv.submit_dispatch(QueueId(0), 1, DispatchMode::Direct([groups, 1, 1]), &[(1, 0), (2, 0)], &[], true, false)
            .expect("rt dispatch");
        last = drv.read_buffer(2, 0, nbytes).expect("rt read");
    }
    let rt_us = t_rt.elapsed().as_secs_f64() * 1e6 / iters as f64;
    let copied = drv.read_buffer(3, 0, nbytes).expect("read copy");
    let to_u32 = |b: &[u8]| {
        b.chunks_exact(4)
            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect()
    };
    (to_u32(&last), to_u32(&copied), disp_us, rt_us)
}

fn verify_fail_closed<D: ExtDriver>(drv: &mut D) {
    assert!(drv.release_buffer(1).is_ok());
    assert_eq!(drv.read_buffer(1, 0, 4).expect_err("stale read").kind, GpuErrorKind::StaleHandle);
    assert_eq!(drv.release_buffer(999).expect_err("stale free").kind, GpuErrorKind::StaleHandle);
    assert_eq!(drv.set_math("bogus").expect_err("bogus math").kind, GpuErrorKind::Unsupported);
    drv.fault("queue_fault").expect("inject queue_fault");
    let d = BufferDesc {
        label: "b".into(),
        byte_size: 16,
        usage: BufferUsage::STORAGE,
        memory: MemoryKind::DeviceLocal,
    };
    drv.alloc_buffer(10, &d).expect("alloc 10");
    assert_eq!(
        drv.submit_dispatch(QueueId(0), 1, DispatchMode::Direct([1, 1, 1]), &[(10, 0)], &[], false, false)
            .expect_err("queue_fault dispatch")
            .kind,
        GpuErrorKind::QueueFault
    );
    drv.fault("device_lost").expect("inject device_lost");
    assert_eq!(drv.alloc_buffer(11, &d).expect_err("device_lost alloc").kind, GpuErrorKind::DeviceLost);
    drv.recover_device().expect("recover");
    drv.alloc_buffer(11, &d).expect("alloc after recover");
    drv.release_buffer(11).expect("free after recover");
}

#[test]
fn inproc_matches_rpc_bit_exact_and_measures_latency_speedup() {
    let rt_dir = build_rt();
    let is_metal = cfg!(target_os = "macos");
    let (rpc_bin, inproc_lib) = if is_metal {
        (rt_dir.join("slime_gpu_metal"), rt_dir.join("libslime_gpu_metal.dylib"))
    } else {
        (rt_dir.join("slime_gpu_vulkan"), rt_dir.join("libslime_gpu_vulkan.so"))
    };
    let bundle = build_axpy_bundle();
    let input: Vec<f32> = (0..1024).map(|i| (i as f32) * 0.25 - 128.0).collect();
    let expected: Vec<u32> = input.iter().map(|&x| (x * 2.5 + 1.0).to_bits()).collect();

    let mut rpc = NativeGpuDriver::spawn(&rpc_bin).expect("spawn rpc");
    let mut ip = InprocGpuDriver::open(&inproc_lib).expect("open inproc");
    assert!(ip.is_inproc());
    assert_eq!(rpc.device_info().backend, ip.device_info().backend);
    assert_eq!(rpc.device_info().device_name, ip.device_info().device_name);

    let iters = 300;
    let (rpc_out, rpc_copy, rpc_disp_us, rpc_rt_us) =
        run_workload(&mut rpc, &bundle, is_metal, &input, iters);
    let (ip_out, ip_copy, ip_disp_us, ip_rt_us) =
        run_workload(&mut ip, &bundle, is_metal, &input, iters);
    assert_eq!(rpc_out, expected);
    assert_eq!(ip_out, expected);
    assert_eq!(rpc_copy, expected);
    assert_eq!(ip_copy, expected);

    verify_fail_closed(&mut rpc);
    verify_fail_closed(&mut ip);

    eprintln!(
        "g08_inproc_rs backend={:?} device={} iters={iters} rpc_dispatch_us={rpc_disp_us:.2} inproc_dispatch_us={ip_disp_us:.2} dispatch_speedup={:.2}x rpc_rt_us={rpc_rt_us:.2} inproc_rt_us={ip_rt_us:.2} rt_speedup={:.2}x",
        ip.device_info().backend,
        ip.device_info().device_name,
        rpc_disp_us / ip_disp_us.max(0.01),
        rpc_rt_us / ip_rt_us.max(0.01),
    );
}

#[test]
fn inproc_stub_and_missing_lib_fail_closed() {
    let rt_dir = build_rt();
    let d3d_ext = if cfg!(target_os = "macos") { "dylib" } else { "so" };
    let d3d_lib = rt_dir.join(format!("libslime_gpu_d3d12.{d3d_ext}"));
    let err = InprocGpuDriver::open(&d3d_lib)
        .err()
        .expect("d3d12 stub must fail closed");
    assert_eq!(err.kind, GpuErrorKind::Unsupported);
    assert!(InprocGpuDriver::open(&rt_dir.join("does_not_exist.so")).is_err());
}

#[cfg(target_os = "macos")]
#[test]
fn inproc_storage_texture_and_render_quad_match_rpc_bit_exact() {
    const TEX_MSL: &str = r#"
#include <metal_stdlib>
using namespace metal;
kernel void paint_tex(
    texture2d<uint, access::write> out_tex [[texture(0)]],
    uint2 gid [[thread_position_in_grid]]) {
    uint w = out_tex.get_width();
    uint h = out_tex.get_height();
    if (gid.x >= w || gid.y >= h) return;
    uint val = (gid.y << 16) ^ (gid.x * 2654435761u) ^ 0xA5A5u;
    out_tex.write(uint4(val, 0u, 0u, 0u), gid);
}
"#;
    const QUAD_MSL: &str = r#"
#include <metal_stdlib>
using namespace metal;
struct VsOut { float4 pos [[position]]; float2 uv; };
vertex VsOut vs_quad(uint vid [[vertex_id]]) {
    float2 p = float2((vid & 1u) ? 1.0 : -1.0, (vid & 2u) ? 1.0 : -1.0);
    VsOut o; o.pos = float4(p, 0.0, 1.0); o.uv = p * 0.5 + 0.5; return o;
}
fragment float4 fs_quad(VsOut in [[stage_in]]) {
    return float4(in.uv.x, in.uv.y, 0.25, 1.0);
}
"#;

    let rt_dir = build_rt();
    let mut rpc = NativeGpuDriver::spawn(&rt_dir.join("slime_gpu_metal")).expect("spawn rpc");
    let mut ip = InprocGpuDriver::open(&rt_dir.join("libslime_gpu_metal.dylib")).expect("open inproc");

    rpc.set_math_mode("strict").expect("rpc strict math mode");
    ip.set_math_mode("strict").expect("ip strict math mode");

    rpc.compile_pipeline(7, "paint_tex", [4, 4, 1], TEX_MSL.as_bytes()).expect("rpc compile tex");
    ip.compile_pipeline(7, "paint_tex", [4, 4, 1], TEX_MSL.as_bytes()).expect("ip compile tex");

    rpc.create_storage_texture(1, 8, 8, "r32uint").expect("rpc create_tex");
    ip.create_storage_texture(1, 8, 8, "r32uint").expect("ip create_tex");

    rpc.submit_dispatch_with_textures(QueueId(0), 7, DispatchMode::Direct([2, 2, 1]), &[], &[1], &[], false)
        .expect("rpc tex dispatch");
    ip.submit_dispatch_with_textures(QueueId(0), 7, DispatchMode::Direct([2, 2, 1]), &[], &[1], &[], false)
        .expect("ip tex dispatch");

    let rpc_tex = rpc.read_storage_texture(1).expect("rpc read_tex");
    let ip_tex = ip.read_storage_texture(1).expect("ip read_tex");
    assert_eq!(rpc_tex.len(), 8 * 8 * 4);
    assert_eq!(ip_tex, rpc_tex, "inproc READ_TEX diverged from stdio RPC");

    let rpc_quad = rpc.render_quad(8, 8, "vs_quad", "fs_quad", QUAD_MSL).expect("rpc render_quad");
    let ip_quad = ip.render_quad(8, 8, "vs_quad", "fs_quad", QUAD_MSL).expect("ip render_quad");
    assert_eq!(rpc_quad.len(), 8 * 8 * 4);
    assert_eq!(ip_quad, rpc_quad, "inproc RENDER_QUAD diverged from stdio RPC");
    assert!(ip_quad.chunks_exact(4).any(|px| px[3] == 255), "rendered quad alpha must be opaque");

    // Fail-closed checks for texture/render entry points.
    assert_eq!(ip.create_storage_texture(2, 0, 8, "r32uint").expect_err("zero tex").kind, GpuErrorKind::Unsupported);
    assert_eq!(ip.create_storage_texture(2, 8, 8, "bogus").expect_err("bad fmt").kind, GpuErrorKind::Unsupported);
    assert_eq!(ip.read_storage_texture(999).expect_err("missing tex").kind, GpuErrorKind::StaleHandle);
    assert_eq!(ip.render_quad(0, 8, "vs_quad", "fs_quad", QUAD_MSL).expect_err("zero quad").kind, GpuErrorKind::ShaderInvalid);
}
