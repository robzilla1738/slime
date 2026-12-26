//! Verifies `columns<T>` binds to `Gpu.draw_instanced` and `@gpu(compute)`
//! identically to `table<T>` with identical column pruning and host execution.

use slime_cranelift::{JitOptions, LiveSession};
use slime_gpu::{compile_gpu_module, BackendLimits, CompileOptions};
use slime_lower::{compile_to_gpu, compile_to_mir};
use slime_mir::TrapCode;
use slime_vm::{CapabilityProvider, Value, Vm};

#[derive(Default)]
struct RecordingNullGpu {
    calls: Vec<(String, usize)>,
}

impl CapabilityProvider for RecordingNullGpu {
    fn call(&mut self, cap: &str, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
        assert_eq!(cap, "Gpu");
        match method {
            "draw_instanced" => assert!(matches!(args, [Value::Unit, Value::Unit, _, _])),
            "dispatch" => assert!(matches!(args, [Value::Unit, _, _])),
            other => panic!("unexpected GPU method {other}"),
        }
        let ref_count = args.iter().filter(|v| matches!(v, Value::Ref(_))).count();
        self.calls.push((method.to_string(), ref_count));
        Ok(Value::Unit)
    }
}

fn shader_src(collection_decl: &str, ctor: &str, push_method: &str) -> String {
    format!(
        r#"
@copy
struct Particle {{
    pos: vec2,
    vel: vec2,
    life: f32,
}}

@copy
struct Camera {{
    scale: vec2,
}}

@copy
struct Varying {{
    @builtin(position) clip: vec4,
    @location(0) life: f32,
}}

@gpu(vertex)
pub fn vs(
    p: Particle,
    @uniform cam: Camera,
) -> Varying {{
    Varying {{
        clip: vec4(p.pos.x * cam.scale.x, p.pos.y * cam.scale.y, 0.0, 1.0),
        life: p.life,
    }}
}}

@gpu(fragment)
pub fn fs(v: Varying) -> @location(0) vec4 {{
    vec4(v.life, 0.5, 0.25, 1.0)
}}

@gpu(compute)
@workgroup_size(64, 1, 1)
pub fn cs(
    @builtin(global_invocation_id) gid: vec3u,
    @storage(read_write) particles: [Particle],
) {{
    let i = gid.x
    particles[i].pos = particles[i].pos + particles[i].vel
}}

pub fn frame() -> usize uses {{ Gpu }} {{
    let mut ps: {collection_decl} = {ctor}
    ps.{push_method}(Particle {{ pos: vec2(1.0, 2.0), vel: vec2(0.5, 0.25), life: 1.0 }})
    let cam = Camera {{ scale: vec2(1.0, 1.0) }}
    Gpu.draw_instanced(vs, fs, ps, cam)
    Gpu.dispatch(cs, ps, 1u32)
    ps.len()
}}
"#
    )
}

#[test]
fn columns_gpu_matches_table_gpu_lowering_and_pruning() {
    let tbl_src = shader_src("table<Particle>", "table.<Particle>.new()", "insert");
    let col_src = shader_src("columns<Particle>", "columns.<Particle>.new()", "push");

    let tbl_gpu = compile_to_gpu("tbl_gpu", &tbl_src).unwrap_or_else(|d| panic!("{d:?}"));
    let col_gpu = compile_to_gpu("col_gpu", &col_src).unwrap_or_else(|d| panic!("{d:?}"));
    let tbl_bundle = compile_gpu_module(&tbl_gpu, &BackendLimits::default(), &CompileOptions::default())
        .expect("table gpu compile");
    let col_bundle = compile_gpu_module(&col_gpu, &BackendLimits::default(), &CompileOptions::default())
        .expect("columns gpu compile");

    assert_eq!(tbl_bundle.shaders.wgsl, col_bundle.shaders.wgsl);
    assert_eq!(tbl_bundle.shaders.msl, col_bundle.shaders.msl);
    assert_eq!(tbl_bundle.shaders.hlsl, col_bundle.shaders.hlsl);
    assert_eq!(tbl_bundle.shaders.spirv_words, col_bundle.shaders.spirv_words);
    assert_eq!(tbl_bundle.manifest.resources, col_bundle.manifest.resources);
    assert_eq!(tbl_bundle.manifest.entry_points, col_bundle.manifest.entry_points);
    // Vertex shader only reads `pos` and `life`, so `vel` must remain pruned in `fn vs(...)`.
    let vs_sig = col_bundle
        .shaders
        .wgsl
        .lines()
        .find(|l| l.starts_with("fn vs("))
        .expect("vs signature in WGSL");
    assert!(
        vs_sig.contains("p_pos") && vs_sig.contains("p_life") && !vs_sig.contains("p_vel"),
        "expected vertex column `vel` to be pruned from signature: {vs_sig}"
    );

    // Host execution with recording null GPU confirms `columns<T>` borrows identically to `table<T>`.
    let tbl_mir = compile_to_mir("tbl_host", &tbl_src).unwrap_or_else(|d| panic!("{d:?}"));
    let col_mir = compile_to_mir("col_host", &col_src).unwrap_or_else(|d| panic!("{d:?}"));
    let mut tbl_vm_caps = RecordingNullGpu::default();
    let mut tbl_vm = Vm::new(&tbl_mir);
    let tbl_vm_val = tbl_vm
        .call_by_name_with_caps("frame", vec![], &mut tbl_vm_caps, None)
        .expect("vm frame with table + Gpu.Null");
    assert_eq!(tbl_vm_val, Value::U64(1));

    let mut vm_caps = RecordingNullGpu::default();
    let mut vm = Vm::new(&col_mir);
    let vm_val = vm
        .call_by_name_with_caps("frame", vec![], &mut vm_caps, None)
        .expect("vm frame with columns + Gpu.Null");
    assert_eq!(vm_val, Value::U64(1));
    assert_eq!(vm_caps.calls, tbl_vm_caps.calls);
    assert_eq!(
        vm_caps.calls,
        vec![("draw_instanced".into(), 1), ("dispatch".into(), 1)]
    );

    // Cranelift matches `table<T>` behavior identically when a non-copy resource is borrowed as `Ref`.
    let mut tbl_jit_caps = RecordingNullGpu::default();
    let mut tbl_jit = LiveSession::new(tbl_mir, JitOptions::default()).expect("tbl jit compile");
    let tbl_jit_res = tbl_jit.call_by_name_with_caps("frame", vec![], &mut tbl_jit_caps);

    let mut jit_caps = RecordingNullGpu::default();
    let mut jit = LiveSession::new(col_mir, JitOptions::default()).expect("col jit compile");
    let jit_res = jit.call_by_name_with_caps("frame", vec![], &mut jit_caps);
    match (&tbl_jit_res, &jit_res) {
        (Ok(tv), Ok(cv)) => assert_eq!(tv, cv),
        (
            Err(slime_cranelift::CraneliftError::Trap { code: tc, .. }),
            Err(slime_cranelift::CraneliftError::Trap { code: cc, .. }),
        ) => assert_eq!(tc, cc),
        other => panic!("table vs columns JIT Gpu call mismatch: {other:?}"),
    }
    assert_eq!(jit_caps.calls, tbl_jit_caps.calls);
}
