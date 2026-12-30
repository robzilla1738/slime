//! G01 Raised Bar + Two-Stage Pipeline Parity Suite:
//! - Lowers pure heap-free functions from `std/*.slime` and normal Slime constructs
//!   (structs, tagged enums, `match`, generics, compile-time closures, fixed arrays,
//!   loops, `i8`/`u8`/`i16`/`u16`/`i32`/`u32`/`i64`/`u64`/`f32`/`f64`/`usize`)
//!   directly from `slime_mir::Module` to `GpuModule` -> WGSL/SPIR-V/MSL/HLSL.
//! - Runs every lowered kernel in `slime-vm::gpu_oracle` and compares against CPU `Vm`.
//! - Compiles a two-stage pipeline from a single Slime source and verifies Metal GPU
//!   execution on macOS matches the scalar executor.
//! - Verifies check-time refusals name the line number and missing chip feature.

use std::collections::BTreeMap;

use slime_gpu::{compile_gpu_module, BackendLimits, CompileOptions};
use slime_lower::{compile_mir_fn_to_gpu, compile_pipeline_from_source};
use slime_mir::passes::gpu::GpuTargetProfile;
use slime_vm::gpu_oracle::{run_compute, OracleValue};
use slime_vm::{NullCapabilities, Value, Vm};

fn to_oracle_arg(v: &Value) -> OracleValue {
    match v {
        Value::Unit => OracleValue::U32(0),
        Value::Bool(b) => OracleValue::U32(u32::from(*b)),
        Value::I32(x) => OracleValue::I32(*x),
        Value::U32(x) => OracleValue::U32(*x),
        Value::F32(x) => OracleValue::F32(*x),
        Value::I64(x) => {
            let bits = *x as u64;
            OracleValue::vec_u32(&[bits as u32, (bits >> 32) as u32])
        }
        Value::U64(x) => OracleValue::vec_u32(&[*x as u32, (*x >> 32) as u32]),
        Value::F64(x) => {
            let bits = x.to_bits();
            OracleValue::vec_u32(&[bits as u32, (bits >> 32) as u32])
        }
        Value::Vec2(v) => OracleValue::vec_f32(v),
        Value::Vec3(v) => OracleValue::vec_f32(v),
        Value::Vec4(v) => OracleValue::vec_f32(v),
        Value::Struct { id, fields } => OracleValue::Struct {
            id: slime_gpu::GpuStructId(id.0),
            fields: fields.iter().map(to_oracle_arg).collect(),
        },
        other => panic!("unsupported oracle test arg {other:?}"),
    }
}

fn check_kernel_cpu_vs_gpu_oracle(
    label: &str,
    source: &str,
    fn_name: &str,
    cases: &[Vec<Value>],
) {
    let (mir, kernel) = compile_mir_fn_to_gpu(
        label,
        source,
        fn_name,
        GpuTargetProfile::portable_emulated_64(),
        64,
    )
    .unwrap_or_else(|e| panic!("[{label}] MIR-to-GPU check failed: {e:?}"));

    // Finished-when invariant: NO kernel passes the check and then fails to build!
    let bundle = compile_gpu_module(
        &kernel.gpu_module,
        &BackendLimits::default(),
        &CompileOptions::default(),
    )
    .unwrap_or_else(|e| panic!("[{label}] passed check but failed Naga/backend emit: {e}"));
    assert!(bundle.shaders.wgsl.contains("@compute"), "[{label}] missing @compute");
    assert!(!bundle.shaders.spirv_words.is_empty(), "[{label}] empty SPIR-V");
    assert!(bundle.shaders.msl.contains("kernel void"), "[{label}] missing MSL kernel");
    assert!(!bundle.shaders.hlsl.is_empty(), "[{label}] empty HLSL");

    let mir_fid = mir
        .functions
        .iter()
        .find(|f| f.name == fn_name)
        .expect("mir fn")
        .id;
    let mut vm = Vm::new(&mir);
    let mut caps = NullCapabilities;

    let n = cases.len();
    let mut globals = BTreeMap::new();
    let num_inputs = kernel.input_types.len();
    for pi in 0..num_inputs {
        let col: Vec<OracleValue> = cases.iter().map(|row| to_oracle_arg(&row[pi])).collect();
        globals.insert(pi as u32, OracleValue::Array(col));
    }
    let out_slot = num_inputs as u32;
    let count_slot = out_slot + 1;
    globals.insert(out_slot, OracleValue::Array(vec![OracleValue::Unit; 64.max(n)]));
    globals.insert(count_slot, OracleValue::U32(n as u32));

    let groups = (n.max(1) as u32).div_ceil(64);
    run_compute(&kernel.gpu_module, &kernel.entry_name, [groups, 1, 1], &mut globals)
        .unwrap_or_else(|e| panic!("[{label}] gpu_oracle run_compute failed: {e:?}"));

    let OracleValue::Array(gpu_out) = &globals[&out_slot] else {
        panic!("[{label}] expected array output");
    };

    for (i, args) in cases.iter().enumerate() {
        let cpu = vm
            .call(mir_fid, args.clone(), &mut caps, None)
            .unwrap_or_else(|e| panic!("[{label}] CPU VM failed row {i}: {e:?}"));
        let got = &gpu_out[i];
        match (&cpu, got) {
            (Value::I32(c), OracleValue::I32(g)) => assert_eq!(c, g, "[{label}] row {i}"),
            (Value::U32(c), OracleValue::U32(g)) => assert_eq!(c, g, "[{label}] row {i}"),
            (Value::Bool(c), OracleValue::U32(g)) => assert_eq!(u32::from(*c), *g, "[{label}] row {i}"),
            (Value::I64(c), OracleValue::Vec { bits, .. }) => {
                let got_u = u64::from(bits[0]) | (u64::from(bits[1]) << 32);
                assert_eq!(*c as u64, got_u, "[{label}] i64 row {i}");
            }
            (Value::U64(c), OracleValue::Vec { bits, .. }) => {
                let got_u = u64::from(bits[0]) | (u64::from(bits[1]) << 32);
                assert_eq!(*c, got_u, "[{label}] u64 row {i}");
            }
            (Value::F64(c), OracleValue::Vec { bits, .. }) => {
                let got_f = f64::from_bits(u64::from(bits[0]) | (u64::from(bits[1]) << 32));
                if c.is_nan() {
                    assert!(got_f.is_nan(), "[{label}] f64 NaN row {i}");
                } else {
                    assert!(
                        (c - got_f).abs() <= 1e-12 * c.abs().max(1.0),
                        "[{label}] f64 row {i}: cpu={c} gpu={got_f}"
                    );
                }
            }
            (Value::F32(c), OracleValue::F32(g)) => {
                assert!(
                    c.to_bits() == g.to_bits() || (c - g).abs() <= 1e-5 * c.abs().max(1.0),
                    "[{label}] f32 row {i}: cpu={c} gpu={g}"
                );
            }
            (Value::Vec4(c), OracleValue::Vec { lanes, .. }) => {
                for l in 0..4 {
                    assert!((c[l] - lanes[l]).abs() <= 1e-5, "[{label}] vec4 row {i} lane {l}");
                }
            }
            other => panic!("[{label}] unhandled comparison {other:?}"),
        }
    }
}

#[test]
fn pure_std_functions_and_normal_slime_run_via_mir_to_gpu() {
    // 1. std/math.slime pure functions (lerp, clamp01, smoothstep, wrap_angle, mat4_ortho, Rng)
    let math_src = format!(
        "{}\n{}",
        include_str!("../../../std/math.slime"),
        r#"
fn k_lerp(t: f32) -> f32 { lerp(10.0, 20.0, t) }
fn k_smoothstep(x: f32) -> f32 { smoothstep(0.0, 1.0, x) }
fn k_rng32(seed: u32) -> u32 {
    let mut r = Rng.seed(seed)
    r.next_u32()
}
"#
    );
    check_kernel_cpu_vs_gpu_oracle("std_math_lerp", &math_src, "k_lerp", &[vec![Value::F32(0.0)], vec![Value::F32(0.25)], vec![Value::F32(1.0)]]);
    check_kernel_cpu_vs_gpu_oracle("std_math_smoothstep", &math_src, "k_smoothstep", &[vec![Value::F32(-0.5)], vec![Value::F32(0.5)], vec![Value::F32(1.5)]]);
    check_kernel_cpu_vs_gpu_oracle("std_math_rng32", &math_src, "k_rng32", &[vec![Value::U32(0)], vec![Value::U32(42)], vec![Value::U32(9999)]]);

    // 2. std/color.slime (structs, associated fns, match on sector, palette_neon)
    let color_src = format!(
        "{}\n{}",
        include_str!("../../../std/color.slime"),
        r#"
fn k_hsv(h: f32) -> vec4 {
    hsv_to_rgba(Hsva { h, s: 1.0, v: 0.75, a: 1.0 }).to_vec4()
}
fn k_palette(i: u32) -> vec4 { palette_neon(i).to_vec4() }
"#
    );
    check_kernel_cpu_vs_gpu_oracle("std_color_hsv", &color_src, "k_hsv", &[vec![Value::F32(0.0)], vec![Value::F32(0.2)], vec![Value::F32(0.5)], vec![Value::F32(0.85)]]);
    check_kernel_cpu_vs_gpu_oracle("std_color_palette", &color_src, "k_palette", &[vec![Value::U32(0)], vec![Value::U32(1)], vec![Value::U32(2)], vec![Value::U32(7)]]);

    // 3. std/audio.slime pure DSP (soft_clip)
    let audio_src = include_str!("../../../std/audio.slime");
    check_kernel_cpu_vs_gpu_oracle("std_audio_soft_clip", audio_src, "soft_clip", &[vec![Value::F32(-2.0)], vec![Value::F32(-0.3)], vec![Value::F32(0.0)], vec![Value::F32(0.7)], vec![Value::F32(3.0)]]);

    // 4. std/rand.slime 64-bit RNG (emulated u64 & f64!)
    let rand_src = format!(
        "{}\n{}",
        include_str!("../../../std/rand.slime"),
        r#"
fn k_rand64(seed: u32) -> u64 {
    let mut r = Rng.seed(seed)
    r.next_u64()
}
fn k_range_i32(seed: u32) -> i32 {
    let mut r = Rng.seed(seed)
    r.range_i32(-10, 25)
}
"#
    );
    check_kernel_cpu_vs_gpu_oracle("std_rand_u64", &rand_src, "k_rand64", &[vec![Value::U32(1)], vec![Value::U32(42)], vec![Value::U32(123456)]]);
    check_kernel_cpu_vs_gpu_oracle("std_rand_range", &rand_src, "k_range_i32", &[vec![Value::U32(1)], vec![Value::U32(42)], vec![Value::U32(999)]]);

    // 5. std/wire.slime zigzag 64-bit codec
    let wire_src = r#"
fn k_zigzag_enc(v: i64) -> u64 {
    ((v << 1u32) ^ (v >> 63u32)).to_u64()
}
fn k_zigzag_dec(v: u64) -> i64 {
    (v >> 1u32).to_i64() ^ -((v & 1u64).to_i64())
}
"#;
    check_kernel_cpu_vs_gpu_oracle("wire_zigzag_enc", wire_src, "k_zigzag_enc", &[vec![Value::I64(0)], vec![Value::I64(-1)], vec![Value::I64(1)], vec![Value::I64(-123456789012)]]);
    check_kernel_cpu_vs_gpu_oracle("wire_zigzag_dec", wire_src, "k_zigzag_dec", &[vec![Value::U64(0)], vec![Value::U64(1)], vec![Value::U64(2)], vec![Value::U64(246913578023)]]);

    // 6. Emulated f64 arithmetic + comparisons
    let f64_src = r#"
fn k_f64_ops(a: f64, b: f64) -> f64 {
    (a + b) * (a - b) / (b + 3.5)
}
fn k_f64_lt(a: f64, b: f64) -> bool { a < b }
"#;
    check_kernel_cpu_vs_gpu_oracle(
        "f64_arith",
        f64_src,
        "k_f64_ops",
        &[
            vec![Value::F64(1.5), Value::F64(0.5)],
            vec![Value::F64(-12.25), Value::F64(2.75)],
            vec![Value::F64(1000.125), Value::F64(0.25)],
        ],
    );
    check_kernel_cpu_vs_gpu_oracle(
        "f64_lt",
        f64_src,
        "k_f64_lt",
        &[
            vec![Value::F64(-1.0), Value::F64(1.0)],
            vec![Value::F64(5.0), Value::F64(2.0)],
            vec![Value::F64(0.0), Value::F64(-0.0)],
        ],
    );

    // 7. Generic enums (`Option<T>` / `Result<T, E>`), `match`, compile-time closures
    let enum_closure_src = r#"
enum Maybe<T> {
    Nothing,
    Just(T),
}

fn map_maybe<T, U>(m: Maybe<T>, f: fn(T) -> U) -> Maybe<U> {
    match m {
        Maybe.Just(v) => Maybe.Just(f(v)),
        Maybe.Nothing => Maybe.Nothing,
    }
}

fn k_opt_closure(x: i32) -> i32 {
    let o: Option<i32> = if x > 0 { Some(x) } else { None }
    let from_opt = match o {
        Some(v) => v * 3 + 1,
        None => -1,
    }
    let m: Maybe<i32> = if x > 0 { Maybe.Just(from_opt) } else { Maybe.Nothing }
    match map_maybe(m, |v| v + 10) {
        Maybe.Just(v) => v,
        Maybe.Nothing => -1,
    }
}
"#;
    check_kernel_cpu_vs_gpu_oracle(
        "option_enum_closure",
        enum_closure_src,
        "k_opt_closure",
        &[vec![Value::I32(-5)], vec![Value::I32(0)], vec![Value::I32(7)], vec![Value::I32(42)]],
    );

    // 8. std/render.slime (`DrawKind` enum, `u16`, fixed array `[DrawCmd; 16]`, loops)
    let render_src = format!(
        "{}\n{}",
        include_str!("../../../std/render.slime"),
        r#"
fn k_batch(layer: u16) -> u32 {
    let mut b = SpriteBatch16.new()
    let c = DrawCmd {
        kind: .Sprite,
        layer,
        texture_id: 1u16,
        rect: vec4(0.0, 0.0, 1.0, 1.0),
        uv: vec4(0.0, 0.0, 1.0, 1.0),
        color: vec4(1.0, 1.0, 1.0, 1.0),
        radius: 0.0,
    }
    let _ = b.try_push(c)
    let mut c2 = c
    c2.texture_id = 2u16
    let _ = b.try_push(c2)
    b.sort_by_layer_and_texture()
    b.count_texture_switches()
}
"#
    );
    check_kernel_cpu_vs_gpu_oracle(
        "std_render_batch",
        &render_src,
        "k_batch",
        &[vec![Value::U32(0)], vec![Value::U32(3)]],
    );
}

#[test]
fn check_time_refusal_names_line_and_missing_chip_feature() {
    let io_src = "fn bad_io(x: i32) -> i32 {\n    println(\"nope\")\n    x\n}\n";
    let slime_lower::PipelineLowerError::Gpu(errs) =
        compile_mir_fn_to_gpu("bad_io", io_src, "bad_io", GpuTargetProfile::portable_emulated_64(), 64)
            .expect_err("println must fail check")
    else {
        panic!("expected PipelineLowerError::Gpu");
    };
    assert!(
        errs.iter().any(|e| e.missing_feature.as_deref() == Some("host_io") && e.line == Some(2)),
        "expected line 2 + missing_feature=host_io, got {errs:?}"
    );

    let f64_src = "fn need_f64(x: f64) -> f64 {\n    x + 1.0\n}\n";
    let slime_lower::PipelineLowerError::Gpu(errs) =
        compile_mir_fn_to_gpu("need_f64", f64_src, "need_f64", GpuTargetProfile::legacy_strict(), 64)
            .expect_err("strict target without emulation must reject f64")
    else {
        panic!("expected PipelineLowerError::Gpu");
    };
    assert!(
        errs.iter().any(|e| e.missing_feature.as_deref() == Some("native_f64") && e.line.is_some()),
        "expected native_f64 + line number, got {errs:?}"
    );
}

#[test]
fn two_stage_pipeline_compiles_from_one_source_and_matches_metal_if_available() {
    let src = r#"
@cpu_gpu
fn stage1_scale(x: f32) -> f32 { x * 2.0f32 + 1.0f32 }

@cpu_gpu
fn stage2_square(y: f32) -> f32 { y * y }

fn map<A, B>(buf: A, f: B) -> A { buf }

fn run_pipeline(input: f32) -> f32 {
    let s1 = map(input, stage1_scale)
    let s2 = map(s1, stage2_square)
    s2
}
"#;
    let pipe = compile_pipeline_from_source("two_stage", src, "run_pipeline", &BTreeMap::new())
        .expect("two-stage pipeline compiles from one source");
    assert_eq!(pipe.graph.nodes.len(), 2);
    assert!(pipe.bundle.shaders.wgsl.contains("fn stage1_scale_element("));
    assert!(pipe.bundle.shaders.wgsl.contains("fn stage2_square_element("));
    assert!(pipe.bundle.shaders.msl.contains("kernel void"));
    assert!(!pipe.bundle.shaders.spirv_words.is_empty());
    assert!(!pipe.bundle.shaders.hlsl.is_empty());

    // Scalar executor check on 67 elements.
    let xs: Vec<f32> = (0..67).map(|i| i as f32 * 0.25 - 4.0).collect();
    let in_h = slime_mir::graph::BufferHandle::new(slime_mir::graph::BufferId(0), 0);
    let out_h = *pipe.graph.final_outputs.iter().next().expect("final output");
    let res = slime_vm::compute_graph::execute_compute_graph(
        &pipe.graph,
        &pipe.mir,
        BTreeMap::from([(
            in_h,
            slime_vm::compute_graph::GraphBufferData {
                shape: slime_mir::graph::BufferShape::Dense1D(xs.len() as u64),
                values: xs.iter().copied().map(Value::F32).collect(),
            },
        )]),
        &[slime_mir::graph::DeviceCapabilities::scalar()],
    )
    .expect("execute two-stage graph");

    let expected: Vec<f32> = xs.iter().map(|&x| (x * 2.0 + 1.0) * (x * 2.0 + 1.0)).collect();
    for (i, (&exp, got)) in expected.iter().zip(&res.buffers[&out_h].values).enumerate() {
        assert_eq!(*got, Value::F32(exp), "scalar two-stage row {i}");
    }

    // Physical Apple Metal GPU execution of the compiled two-stage pipeline (if available).
    #[cfg(target_os = "macos")]
    {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let tmp = std::env::temp_dir().join(format!("slime-g01-metal-{}", std::process::id()));
        let runner = tmp.with_extension("bin");
        let obj_src = tmp.with_extension("m");
        std::fs::write(
            &obj_src,
            r#"
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
int main(int argc, char **argv) {
    @autoreleasepool {
        if (argc != 5) return 1;
        id<MTLDevice> dev = MTLCreateSystemDefaultDevice();
        if (!dev) return 2;
        NSData *data = [[NSFileHandle fileHandleWithStandardInput] readDataToEndOfFile];
        NSUInteger n = strtoul(argv[1], NULL, 10);
        NSUInteger bytes = n * 4;
        if (bytes >= data.length) return 3;
        NSError *err = nil;
        NSString *src = [[NSString alloc] initWithBytes:(const uint8_t *)data.bytes + bytes
            length:data.length - bytes encoding:NSUTF8StringEncoding];
        id<MTLLibrary> lib = [dev newLibraryWithSource:src options:nil error:&err];
        if (!lib) { NSLog(@"lib: %@", err); return 4; }
        id<MTLFunction> f1 = [lib newFunctionWithName:[NSString stringWithUTF8String:argv[2]]];
        id<MTLFunction> f2 = [lib newFunctionWithName:[NSString stringWithUTF8String:argv[3]]];
        if (!f1 || !f2) return 5;
        id<MTLComputePipelineState> p1 = [dev newComputePipelineStateWithFunction:f1 error:&err];
        id<MTLComputePipelineState> p2 = [dev newComputePipelineStateWithFunction:f2 error:&err];
        if (!p1 || !p2) return 6;
        uint32_t count = (uint32_t)n;
        NSUInteger cap = ((n + 63) / 64) * 64 * 4;
        id<MTLBuffer> b0 = [dev newBufferWithLength:cap options:MTLResourceStorageModeShared];
        id<MTLBuffer> b1 = [dev newBufferWithLength:cap options:MTLResourceStorageModeShared];
        id<MTLBuffer> b2 = [dev newBufferWithLength:cap options:MTLResourceStorageModeShared];
        memcpy(b0.contents, data.bytes, bytes);
        memset(b2.contents, 0xA5, cap);
        id<MTLCommandQueue> q = [dev newCommandQueue];
        id<MTLCommandBuffer> cb = [q commandBuffer];
        id<MTLComputeCommandEncoder> enc = [cb computeCommandEncoder];
        MTLSize grid = MTLSizeMake((n + 63) / 64, 1, 1);
        MTLSize tg = MTLSizeMake(64, 1, 1);
        [enc setComputePipelineState:p1];
        [enc setBuffer:b0 offset:0 atIndex:0];
        [enc setBuffer:b1 offset:0 atIndex:1];
        [enc setBytes:&count length:4 atIndex:2];
        [enc dispatchThreadgroups:grid threadsPerThreadgroup:tg];
        [enc memoryBarrierWithScope:MTLBarrierScopeBuffers];
        [enc setComputePipelineState:p2];
        [enc setBuffer:b1 offset:0 atIndex:0];
        [enc setBuffer:b2 offset:0 atIndex:1];
        [enc setBytes:&count length:4 atIndex:2];
        [enc dispatchThreadgroups:grid threadsPerThreadgroup:tg];
        [enc endEncoding];
        [cb commit];
        [cb waitUntilCompleted];
        if (cb.status != MTLCommandBufferStatusCompleted) return 7;
        fwrite(b2.contents, 1, bytes, stdout);
        return 0;
    }
}
"#,
        )
        .expect("write metal runner");
        let cc = Command::new("clang")
            .args([
                "-fobjc-arc",
                "-O2",
                "-framework",
                "Metal",
                "-framework",
                "Foundation",
            ])
            .arg(&obj_src)
            .arg("-o")
            .arg(&runner)
            .status()
            .expect("compile metal runner");
        assert!(cc.success(), "clang failed");
        let e1 = &pipe.bundle.manifest.entry_points[0].msl_name;
        let e2 = &pipe.bundle.manifest.entry_points[1].msl_name;
        let mut child = Command::new(&runner)
            .args([xs.len().to_string(), e1.clone(), e2.clone(), "0".into()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn metal runner");
        let stdin = child.stdin.as_mut().expect("stdin");
        let in_bytes: Vec<u8> = xs.iter().flat_map(|f| f.to_ne_bytes()).collect();
        stdin.write_all(&in_bytes).expect("write inputs");
        stdin.write_all(pipe.bundle.shaders.msl.as_bytes()).expect("write msl");
        drop(child.stdin.take());
        let out = child.wait_with_output().expect("wait metal");
        let _ = std::fs::remove_file(&obj_src);
        let _ = std::fs::remove_file(&runner);
        assert!(out.status.success(), "metal run failed: {:?} {}", out.status, String::from_utf8_lossy(&out.stderr));
        for (i, (chunk, &exp)) in out.stdout.chunks_exact(4).zip(&expected).enumerate() {
            let got = f32::from_ne_bytes(chunk.try_into().expect("4 bytes"));
            assert_eq!(got.to_bits(), exp.to_bits(), "Metal two-stage row {i}: got={got} exp={exp}");
        }
    }
}
